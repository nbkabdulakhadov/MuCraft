//! String, RegExp, Number, BigInt, Math, JSON, Date and what of Intl is
//! used most.

use super::lib_core::arg;
use super::object::{number, R};
use super::parse::Bin;
use super::value::*;
use super::vm::Interp;
use crate::js::bigint::BigInt;
use crate::js::date;
use crate::js::regex::{Captures, Regex};
use std::rc::Rc;

/// A text as an expression sees it: by units, or by characters with
/// `u`, and then where each begins.
pub struct Seen {
    text: Str,
    unicode: bool,
    chars: Vec<char>,
    at: Vec<u32>,
}

impl Seen {
    fn new(s: &Str, unicode: bool) -> Seen {
        let (mut chars, mut at) = (Vec::new(), Vec::new());
        if s.is_ascii() {
            chars.extend(s.bytes_iter());
        } else if unicode {
            let mut n = 0;
            for c in s.chars() {
                chars.push(c);
                at.push(n);
                n += if (c as u32) < 0x10000 || (0x10D800..0x10E000).contains(&(c as u32)) { 1 } else { 2 };
            }
            at.push(n);
        } else {
            chars.extend(s.units().iter().map(|u| char::from_u32(*u as u32).unwrap_or_else(|| char::from_u32(0x10_0000 + *u as u32).unwrap_or(' '))));
        }
        Seen { text: s.clone(), unicode, chars, at }
    }

    /// The match at or after a unit, in units.
    fn find(&self, r: &Regex, from: usize) -> Option<Captures> {
        if self.at.is_empty() {
            return if from > self.chars.len() { None } else { r.exec_at(&self.chars, from) };
        }
        let i = self.at.partition_point(|a| (*a as usize) < from);
        if i >= self.at.len() {
            return None;
        }
        let u = |i: usize| self.at[i] as usize;
        r.exec_at(&self.chars, i).map(|c| c.into_iter().map(|g| g.map(|(a, b)| (u(a), u(b)))).collect())
    }
}

impl Str {
    fn bytes_iter(&self) -> impl Iterator<Item = char> + '_ {
        self.as_bytes().iter().map(|b| *b as char)
    }
}

pub fn setup(it: &mut Interp) {
    string(it);
    regexp(it);
    numbers(it);
    math(it);
    json(it);
    dates(it);
    intl(it);
}

fn this_text(it: &mut Interp, this: &Value) -> R<Str> {
    if this.is_nullish() {
        return Err(it.type_error("String.prototype method called on null or undefined"));
    }
    it.to_text(this)
}

fn index_of(s: &Str, t: &Str, from: usize) -> Option<usize> {
    if s.is_ascii() {
        return if from > s.len() { None } else { s[from..].find(&**t).map(|i| i + from) };
    }
    let (a, b) = (s.units(), t.units());
    if b.is_empty() {
        return Some(from.min(a.len()));
    }
    (from..(a.len() + 1).saturating_sub(b.len())).find(|i| a[*i] == b[0] && a[*i..].starts_with(b))
}

fn regex_of(v: &Value) -> Option<Rc<Regex>> {
    if let Kind::RegExp(r) = &v.as_obj()?.borrow().kind { Some(r.clone()) } else { None }
}

/// What a search object does by itself, when it is no regular expression.
fn own_way(it: &mut Interp, v: &Value, name: &str) -> R<Option<Value>> {
    if !matches!(v, Value::Obj(_)) || regex_of(v).is_some() {
        return Ok(None);
    }
    let Some((_, k)) = known_symbols().find(|x| x.0 == name) else { return Ok(None) };
    let f = it.get(v, k)?;
    Ok(f.is_callable().then_some(f))
}

fn string(it: &mut Interp) {
    let p = it.p.string.clone();
    let c = it.class("String", 1, &p, |it, _, a| {
        let new = it.is_new();
        let s: Str = match a.first() {
            None => "".into(),
            Some(v @ Value::Sym(_)) if !new => v.text(),
            Some(v) => it.to_text(v)?,
        };
        if new { it.to_object(&s.into()).map(Value::Obj) } else { Ok(s.into()) }
    });
    it.method(&c, "fromCharCode", 1, |it, _, a| {
        let u = a.iter().map(|v| Ok(int32(it.to_number(v)?) as u16)).collect::<R<Vec<_>>>()?;
        Ok(Str::from_units(&u).into())
    });
    it.method(&c, "fromCodePoint", 1, |it, _, a| {
        let mut u = Vec::new();
        for v in a {
            let n = it.to_number(v)?;
            match n as u32 {
                x if n != n.trunc() || n < 0.0 || n > 0x10FFFF as f64 => return Err(it.error("RangeError", &format!("Invalid code point {}", if n.is_nan() { "NaN".into() } else { x.to_string() }))),
                x if x < 0x10000 => u.push(x as u16),
                x => u.extend([0xD800 + (x - 0x10000 >> 10) as u16, 0xDC00 + (x - 0x10000 & 1023) as u16]),
            }
        }
        Ok(Str::from_units(&u).into())
    });
    it.method(&c, "raw", 1, |it, _, a| {
        let raw = it.get(&arg(a, 0), key::RAW)?;
        let mut s = String::new();
        for (i, t) in it.items(&raw)?.iter().enumerate() {
            if let Some(v) = a.get(i).filter(|_| i > 0) {
                s.push_str(&it.to_text(v)?);
            }
            s.push_str(&it.to_text(t)?);
        }
        Ok(s.into())
    });
    for n in ["toString", "valueOf"] {
        it.method(&p, n, 0, |it, this, _| match this {
            Value::Str(_) => Ok(this.clone()),
            Value::Obj(o) => match &o.borrow().kind {
                Kind::Boxed(v @ Value::Str(_)) => Ok(v.clone()),
                _ => Err(it.type_error("this is no string")),
            },
            _ => Err(it.type_error("this is no string")),
        });
    }
    it.method(&p, "at", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let (n, i) = (s.len16() as f64, it.to_int(&arg(a, 0))?);
        let i = if i < 0.0 { n + i } else { i };
        Ok(if i < 0.0 || i >= n { Value::Undef } else { s.cut(i as usize, i as usize + 1).into() })
    });
    it.method(&p, "charAt", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let i = it.to_int(&arg(a, 0))?;
        Ok(if i < 0.0 || i >= s.len16() as f64 { "".into() } else { s.cut(i as usize, i as usize + 1).into() })
    });
    it.method(&p, "charCodeAt", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let i = it.to_int(&arg(a, 0))?;
        Ok(if i < 0.0 { f64::NAN } else { s.unit(i as usize).map_or(f64::NAN, |u| u as f64) }.into())
    });
    it.method(&p, "codePointAt", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let i = it.to_int(&arg(a, 0))?;
        let Some(u) = (if i < 0.0 { None } else { s.unit(i as usize) }) else { return Ok(Value::Undef) };
        let low = s.unit(i as usize + 1).filter(|l| (0xD800..0xDC00).contains(&u) && (0xDC00..0xE000).contains(l));
        Ok(match low {
            Some(l) => 0x10000 + ((u as u32 - 0xD800) << 10) + (l as u32 - 0xDC00),
            None => u as u32,
        }
        .to_string()
        .parse::<f64>()
        .unwrap_or(0.0)
        .into())
    });
    it.method(&p, "concat", 1, |it, this, a| {
        let mut s = this_text(it, this)?;
        for v in a {
            s = s.join(&it.to_text(v)?);
        }
        Ok(s.into())
    });
    it.method(&p, "includes", 1, |it, this, a| {
        let s = this_text(it, this)?;
        if regex_of(&arg(a, 0)).is_some() {
            return Err(it.type_error("First argument to String.prototype.includes must not be a regular expression"));
        }
        let t = it.to_text(&arg(a, 0))?;
        let from = it.to_int(&arg(a, 1))?.max(0.0) as usize;
        Ok(index_of(&s, &t, from).is_some().into())
    });
    it.method(&p, "startsWith", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let t = it.to_text(&arg(a, 0))?;
        let i = it.place(a.get(1), s.len16(), 0)?;
        Ok(if i == 0 { s.starts_with(&*t) } else { s.units()[i..].starts_with(t.units()) }.into())
    });
    it.method(&p, "endsWith", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let t = it.to_text(&arg(a, 0))?;
        let n = s.len16();
        let i = it.place(a.get(1), n, n)?;
        Ok(if i == n { s.ends_with(&*t) } else { s.units()[..i].ends_with(t.units()) }.into())
    });
    it.method(&p, "indexOf", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let t = it.to_text(&arg(a, 0))?;
        let from = (it.to_int(&arg(a, 1))?.max(0.0) as usize).min(s.len16());
        Ok(index_of(&s, &t, from).map_or(-1.0, |i| i as f64).into())
    });
    it.method(&p, "lastIndexOf", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let t = it.to_text(&arg(a, 0))?;
        let from = it.to_number(&arg(a, 1))?;
        let (x, y) = (s.units(), t.units());
        let most = x.len().saturating_sub(y.len());
        let from = if from.is_nan() { most } else { (from.max(0.0) as usize).min(most) };
        let i = if y.len() > x.len() { None } else { (0..=from).rev().find(|i| x[*i..].starts_with(y)) };
        Ok(i.map_or(-1.0, |i| i as f64).into())
    });
    it.method(&p, "slice", 2, |it, this, a| {
        let s = this_text(it, this)?;
        let n = s.len16();
        let (x, y) = (it.place(a.first(), n, 0)?, it.place(a.get(1), n, n)?);
        Ok(s.cut(x, y).into())
    });
    it.method(&p, "substring", 2, |it, this, a| {
        let s = this_text(it, this)?;
        let n = s.len16() as f64;
        let x = it.to_int(&arg(a, 0))?.clamp(0.0, n) as usize;
        let y = if arg(a, 1).is_undef() { n } else { it.to_int(&arg(a, 1))?.clamp(0.0, n) } as usize;
        Ok(s.cut(x.min(y), x.max(y)).into())
    });
    it.method(&p, "substr", 2, |it, this, a| {
        let s = this_text(it, this)?;
        let n = s.len16();
        let x = it.place(a.first(), n, 0)?;
        let y = if arg(a, 1).is_undef() { n } else { x + it.to_int(&arg(a, 1))?.clamp(0.0, n as f64) as usize };
        Ok(s.cut(x, y).into())
    });
    for (n, up) in [("toLowerCase", false), ("toLocaleLowerCase", false), ("toUpperCase", true), ("toLocaleUpperCase", true)] {
        it.method(&p, n, 0, move |it, this, _| {
            let s = this_text(it, this)?;
            Ok(if up { s.to_uppercase() } else { s.to_lowercase() }.into())
        });
    }
    for (n, start, end) in [("trim", true, true), ("trimStart", true, false), ("trimLeft", true, false), ("trimEnd", false, true), ("trimRight", false, true)] {
        it.method(&p, n, 0, move |it, this, _| {
            let s = this_text(it, this)?;
            let mut t = &*s;
            if start {
                t = t.trim_start_matches(is_space);
            }
            if end {
                t = t.trim_end_matches(is_space);
            }
            Ok(if t.len() == s.len() { s.into() } else { t.into() })
        });
    }
    for (n, end) in [("padStart", false), ("padEnd", true)] {
        it.method(&p, n, 2, move |it, this, a| {
            let s = this_text(it, this)?;
            let n = it.to_int(&arg(a, 0))?.max(0.0) as usize;
            let f: Str = if arg(a, 1).is_undef() { " ".into() } else { it.to_text(&arg(a, 1))? };
            let have = s.len16();
            if n <= have || f.is_empty() {
                return Ok(s.into());
            }
            if n > 1 << 29 {
                return Err(it.error("RangeError", "Invalid string length"));
            }
            let u: Vec<u16> = f.units().iter().copied().cycle().take(n - have).collect();
            let u = Str::from_units(&u);
            Ok(if end { s.join(&u) } else { u.join(&s) }.into())
        });
    }
    it.method(&p, "repeat", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let n = it.to_int(&arg(a, 0))?;
        if n < 0.0 || n.is_infinite() {
            return Err(it.error("RangeError", &format!("Invalid count value: {}", arg(a, 0).text())));
        }
        if s.bytes() as f64 * n > (1 << 29) as f64 {
            return Err(it.error("RangeError", "Invalid string length"));
        }
        Ok(s.repeat(n as usize).into())
    });
    it.method(&p, "localeCompare", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let t = it.to_text(&arg(a, 0))?;
        Ok((collate(&s, &t) as i32 as f64).into())
    });
    it.method(&p, "normalize", 0, |it, this, a| {
        let s = this_text(it, this)?;
        let f = if arg(a, 0).is_undef() { "NFC".into() } else { it.to_text(&arg(a, 0))? };
        if s.is_ascii() {
            return Ok(s.into());
        }
        Ok(if f.ends_with('D') { apart(&s) } else { together(&s) }.into())
    });
    it.method(&p, "isWellFormed", 0, |it, this, _| Ok(this_text(it, this)?.chars().all(|c| !(0x10D800..0x10E000).contains(&(c as u32))).into()));
    it.method(&p, "toWellFormed", 0, |it, this, _| Ok(this_text(it, this)?.whole().into()));
    let iter = it.native("[Symbol.iterator]", 0, |it, this, _| {
        let s = this_text(it, this)?;
        Ok(it.walker(Walk::Text(s, 0)))
    });
    p.borrow_mut().props.put(ITERATOR, QUIET, iter.into());

    // With regular expressions.
    it.method(&p, "split", 2, |it, this, a| {
        if let Some(f) = own_way(it, &arg(a, 0), "split")? {
            return it.call(&f, &arg(a, 0), &[this.clone(), arg(a, 1)]);
        }
        let s = this_text(it, this)?;
        let most = if arg(a, 1).is_undef() { usize::MAX } else { int32(it.to_number(&arg(a, 1))?) as u32 as usize };
        let mut out: Vec<Value> = Vec::new();
        if let Some(r) = regex_of(&arg(a, 0)) {
            let n = s.len16();
            let seen = it.seen(&s, r.unicode);
            if n == 0 {
                if seen.find(&r, 0).is_none() {
                    out.push(s.into());
                }
                return Ok(it.array(out));
            }
            let (mut last, mut at) = (0, 0);
            while at < n {
                let Some(c) = seen.find(&r, at) else { break };
                let (x, y) = c[0].unwrap_or((0, 0));
                if x >= n {
                    break;
                }
                if y == last {
                    at = x + 1;
                    continue;
                }
                out.push(s.cut(last, x).into());
                out.extend(c[1..].iter().map(|g| g.map_or(Value::Undef, |(a, b)| s.cut(a, b).into())));
                (last, at) = (y, y);
                if out.len() >= most {
                    break;
                }
            }
            out.push(s.cut(last, n).into());
            out.truncate(most);
            return Ok(it.array(out));
        }
        if arg(a, 0).is_undef() {
            return Ok(it.array(if most == 0 { Vec::new() } else { vec![s.into()] }));
        }
        let t = it.to_text(&arg(a, 0))?;
        if t.is_empty() {
            let n = s.len16().min(most);
            out.extend((0..n).map(|i| Value::Str(s.cut(i, i + 1))));
        } else if s.is_ascii() || !t.chars().any(|c| (0x10D800..0x10E000).contains(&(c as u32))) {
            out.extend(s.split(&*t).take(most).map(Value::from));
        } else {
            let mut last = 0;
            while let Some(i) = index_of(&s, &t, last) {
                out.push(s.cut(last, i).into());
                last = i + t.len16();
            }
            out.push(s.cut(last, s.len16()).into());
            out.truncate(most);
        }
        Ok(it.array(out))
    });
    it.method(&p, "search", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let r = it.regex_for(&arg(a, 0), "")?;
        let seen = it.seen(&s, r.unicode);
        Ok(seen.find(&r, 0).and_then(|c| c[0]).map_or(-1.0, |m| m.0 as f64).into())
    });
    it.method(&p, "match", 1, |it, this, a| {
        if let Some(f) = own_way(it, &arg(a, 0), "match")? {
            return it.call(&f, &arg(a, 0), std::slice::from_ref(this));
        }
        let s = this_text(it, this)?;
        let r = it.regex_for(&arg(a, 0), "")?;
        if !r.global {
            return if regex_of(&arg(a, 0)).is_some() { it.exec(&arg(a, 0), &s) } else { it.exec_free(&r, &s, 0) };
        }
        let l: Vec<Value> = it.matches(&r, &s).iter().filter_map(|c| c[0]).map(|(x, y)| s.cut(x, y).into()).collect();
        if let Value::Obj(_) = arg(a, 0) {
            it.set(&arg(a, 0), key::LAST_INDEX, 0.0.into())?;
        }
        Ok(if l.is_empty() { Value::Null } else { it.array(l) })
    });
    it.method(&p, "matchAll", 1, |it, this, a| {
        let s = this_text(it, this)?;
        let r = it.regex_for(&arg(a, 0), "g")?;
        if !r.global {
            return Err(it.type_error("String.prototype.matchAll called with a non-global RegExp argument"));
        }
        let l: Vec<Value> = it.matches(&r, &s).iter().map(|c| it.match_array(&r, &s, c)).collect();
        Ok(it.walker(Walk::List(l.into_iter())))
    });
    for (n, all) in [("replace", false), ("replaceAll", true)] {
        it.method(&p, n, 2, move |it, this, a| {
            if let Some(f) = own_way(it, &arg(a, 0), "replace")? {
                return it.call(&f, &arg(a, 0), &[this.clone(), arg(a, 1)]);
            }
            let s = this_text(it, this)?;
            let (what, with) = (arg(a, 0), arg(a, 1));
            let with = if with.is_callable() { with } else { it.to_text(&with)?.into() };
            let (found, names) = if let Some(r) = regex_of(&what) {
                if all && !r.global {
                    return Err(it.type_error("replaceAll must be called with a global RegExp"));
                }
                let l = if r.global {
                    it.set(&what, key::LAST_INDEX, 0.0.into())?;
                    it.matches(&r, &s)
                } else {
                    let from = if r.sticky { it.get(&what, key::LAST_INDEX)?.to_num() as usize } else { 0 };
                    let seen = it.seen(&s, r.unicode);
                    let c = seen.find(&r, from);
                    if r.sticky {
                        let to = c.as_ref().and_then(|c| c[0]).map_or(0, |m| m.1);
                        it.set(&what, key::LAST_INDEX, to.into())?;
                    }
                    c.into_iter().collect()
                };
                (l, r.names.clone())
            } else {
                let t = it.to_text(&what)?;
                let n = t.len16();
                let mut l: Vec<Captures> = Vec::new();
                let mut from = 0;
                while let Some(i) = index_of(&s, &t, from) {
                    l.push(vec![Some((i, i + n))]);
                    from = i + n.max(1);
                    if !all || from > s.len16() {
                        break;
                    }
                }
                (l, Vec::new())
            };
            if found.is_empty() {
                return Ok(s.into());
            }
            let mut out = String::with_capacity(s.bytes());
            let mut last = 0;
            for c in &found {
                let (x, y) = c[0].unwrap_or((0, 0));
                out.push_str(&s.cut(last, x));
                match &with {
                    Value::Str(t) => expand(&mut out, t, &s, c, &names),
                    f => {
                        let mut l: Vec<Value> = c.iter().map(|g| g.map_or(Value::Undef, |(a, b)| s.cut(a, b).into())).collect();
                        l.extend([x.into(), s.clone().into()]);
                        if !names.is_empty() {
                            l.push(groups(it, &s, c, &names));
                        }
                        let r = it.call(f, &Value::Undef, &l)?;
                        out.push_str(&it.to_text(&r)?);
                    }
                }
                last = y;
            }
            out.push_str(&s.cut(last, s.len16()));
            Ok(out.into())
        });
    }
}

/// How two texts stand in a dictionary: letters first, then accents, then
/// small before large.
fn collate(a: &str, b: &str) -> std::cmp::Ordering {
    let class = |c: char| if c.is_whitespace() { 0 } else if c.is_alphabetic() { 3 } else if c.is_numeric() { 2 } else { 1 };
    let base = |s: &str| -> Vec<(u8, char)> { apart(s).chars().filter(|c| !('\u{300}'..='\u{36F}').contains(c)).flat_map(char::to_lowercase).map(|c| (class(c), c)).collect() };
    let marks = |s: &str| -> String { apart(s).to_lowercase() };
    let small = |s: &str| -> Vec<bool> { s.chars().map(char::is_uppercase).collect() };
    base(a).cmp(&base(b)).then_with(|| marks(a).cmp(&marks(b))).then_with(|| small(a).cmp(&small(b)))
}

fn apart(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        // Marks beyond the first are taken off one after the other.
        let (mut c, mut marks) = (c, Vec::new());
        while let Some((a, m)) = crate::font::shape::decompose(c).filter(|_| !c.is_ascii()) {
            marks.push(m);
            c = a;
        }
        out.push(c);
        out.extend(marks.iter().rev());
    }
    out
}

fn together(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match out.chars().next_back().and_then(|l| crate::font::shape::compose(l, c)) {
            Some(m) => {
                out.pop();
                out.push(m);
            }
            None => out.push(c),
        }
    }
    out
}

/// The text that `$1` and so on stand for.
fn expand(out: &mut String, t: &str, s: &Str, c: &Captures, names: &[(String, usize)]) {
    let (x, y) = c[0].unwrap_or((0, 0));
    let mut rest = t;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let b = rest.as_bytes();
        let group = |n: usize| c.get(n).copied().flatten().map(|(a, b)| s.cut(a, b));
        let mut used = 1;
        match b.first() {
            Some(b'$') => out.push('$'),
            Some(b'&') => out.push_str(&s.cut(x, y)),
            Some(b'`') => out.push_str(&s.cut(0, x)),
            Some(b'\'') => out.push_str(&s.cut(y, s.len16())),
            Some(d) if d.is_ascii_digit() => {
                let mut n = (d - b'0') as usize;
                if let Some(e) = b.get(1).filter(|e| e.is_ascii_digit()) {
                    let two = n * 10 + (e - b'0') as usize;
                    if two < c.len() {
                        (n, used) = (two, 2);
                    }
                }
                if n > 0 && n < c.len() {
                    out.push_str(&group(n).unwrap_or("".into()));
                } else {
                    out.push('$');
                    used = 0;
                }
            }
            Some(b'<') if !names.is_empty() && rest.contains('>') => {
                let e = rest.find('>').unwrap_or(0);
                if let Some((_, g)) = names.iter().find(|n| n.0 == rest[1..e]) {
                    out.push_str(&group(*g).unwrap_or("".into()));
                }
                used = e + 1;
            }
            _ => {
                out.push('$');
                used = 0;
            }
        }
        rest = &rest[used..];
    }
    out.push_str(rest);
}

fn groups(_: &mut Interp, s: &Str, c: &Captures, names: &[(String, usize)]) -> Value {
    if names.is_empty() {
        return Value::Undef;
    }
    let o = make(Kind::Plain, "Object", None);
    for (n, i) in names {
        let v = c.get(*i).copied().flatten().map_or(Value::Undef, |(a, b)| s.cut(a, b).into());
        // Of two with one name, the one that matched counts.
        let mut b = o.borrow_mut();
        if !v.is_undef() || b.props.get(Key::from(&**n)).is_none() {
            b.props.put(Key::from(&**n), OPEN, v);
        }
    }
    o.into()
}

impl Interp {
    /// A text prepared for expressions; the last one is kept.
    fn seen(&mut self, s: &Str, unicode: bool) -> Rc<Seen> {
        thread_local!(static LAST: std::cell::RefCell<Option<Rc<Seen>>> = const { std::cell::RefCell::new(None) });
        LAST.with_borrow_mut(|l| match l {
            Some(x) if x.unicode == unicode && x.text == *s => x.clone(),
            _ => {
                let x = Rc::new(Seen::new(s, unicode));
                *l = Some(x.clone());
                x
            }
        })
    }

    fn regex_for(&mut self, v: &Value, flags: &str) -> R<Rc<Regex>> {
        if let Some(r) = regex_of(v) {
            return Ok(r);
        }
        let s = if v.is_undef() { "".into() } else { self.to_text(v)? };
        self.regex(&s, &flags.into())
    }

    fn matches(&mut self, r: &Regex, s: &Str) -> Vec<Captures> {
        let seen = self.seen(s, r.unicode);
        let (mut l, mut at) = (Vec::new(), 0);
        while let Some(c) = seen.find(r, at) {
            let (x, y) = c[0].unwrap_or((0, 0));
            at = if x == y { y + 1 } else { y };
            l.push(c);
        }
        l
    }

    fn match_array(&mut self, r: &Regex, s: &Str, c: &Captures) -> Value {
        let l = c.iter().map(|g| g.map_or(Value::Undef, |(a, b)| s.cut(a, b).into())).collect();
        let a = self.array(l);
        let g = groups(self, s, c, &r.names);
        let both = if r.has_indices {
            let l = c.iter().map(|g| g.map_or(Value::Undef, |(a, b)| self.array(vec![a.into(), b.into()]))).collect();
            Some(self.array(l))
        } else {
            None
        };
        if let Value::Obj(o) = &a {
            let mut b = o.borrow_mut();
            b.props.push(key::INDEX_, OPEN, c[0].map_or(0, |m| m.0).into());
            b.props.push(key::INPUT, OPEN, s.clone().into());
            b.props.push(key::GROUPS, OPEN, g);
            if let Some(l) = both {
                b.props.push(Key::from("indices"), OPEN, l);
            }
        }
        a
    }

    fn exec_free(&mut self, r: &Regex, s: &Str, from: usize) -> R {
        let seen = self.seen(s, r.unicode);
        Ok(match seen.find(r, from) {
            Some(c) => self.match_array(r, s, &c),
            None => Value::Null,
        })
    }

    /// `re.exec(s)`.
    fn exec(&mut self, re: &Value, s: &Str) -> R {
        let Some(c) = self.find_in(re, s)? else { return Ok(Value::Null) };
        let Some(r) = regex_of(re) else { return Ok(Value::Null) };
        Ok(self.match_array(&r, s, &c))
    }

    fn find_in(&mut self, re: &Value, s: &Str) -> R<Option<Captures>> {
        let Some(r) = regex_of(re) else { return Err(self.type_error("this is no regular expression")) };
        let moves = r.global || r.sticky;
        let from = if moves {
            let v = self.get(re, key::LAST_INDEX)?;
            self.to_int(&v)?.max(0.0) as usize
        } else {
            0
        };
        let seen = self.seen(s, r.unicode);
        let c = seen.find(&r, from);
        if moves {
            let to = c.as_ref().and_then(|c| c[0]).map_or(0, |m| m.1);
            self.set(re, key::LAST_INDEX, to.into())?;
        }
        Ok(c)
    }
}

fn regexp(it: &mut Interp) {
    let p = it.p.regexp.clone();
    let c = it.class("RegExp", 2, &p, |it, _, a| {
        it.is_new();
        let old = regex_of(&arg(a, 0));
        let s: Str = match &old {
            Some(r) => (&*r.source).into(),
            None if arg(a, 0).is_undef() => "".into(),
            None => it.to_text(&arg(a, 0))?,
        };
        let f: Str = match (&old, arg(a, 1)) {
            (Some(r), Value::Undef) => r.flags().into(),
            (None, Value::Undef) => "".into(),
            (_, v) => it.to_text(&v)?,
        };
        let r = it.regex(&s, &f)?;
        Ok(it.regexp(r))
    });
    it.getter(&c, SPECIES, |_, this| Ok(this.clone()));
    it.method(&p, "exec", 1, |it, this, a| {
        let s = it.to_text(&arg(a, 0))?;
        it.exec(this, &s)
    });
    it.method(&p, "test", 1, |it, this, a| {
        let s = it.to_text(&arg(a, 0))?;
        Ok(it.find_in(this, &s)?.is_some().into())
    });
    it.method(&p, "toString", 0, |it, this, _| {
        let (s, f) = (it.get(this, Key::from("source"))?, it.get(this, Key::from("flags"))?);
        Ok(format!("/{}/{}", s.text(), f.text()).into())
    });
    it.method(&p, "compile", 2, |_, this, _| Ok(this.clone()));
    type Ask = fn(&Regex) -> Value;
    let l: [(&str, Ask); 10] = [
        ("source", |r| if r.source.is_empty() { "(?:)".into() } else { r.source.replace('/', "\\/").replace("\\\\/", "\\/").replace('\n', "\\n").into() }),
        ("flags", |r| r.flags().into()),
        ("global", |r| r.global.into()),
        ("ignoreCase", |r| r.ignore_case.into()),
        ("multiline", |r| r.multiline.into()),
        ("dotAll", |r| r.dot_all.into()),
        ("unicode", |r| r.unicode.into()),
        ("sticky", |r| r.sticky.into()),
        ("hasIndices", |r| r.has_indices.into()),
        ("unicodeSets", |_| false.into()),
    ];
    for (n, f) in l {
        it.getter(&p, Key::from(n), move |_, this| Ok(regex_of(this).map_or(Value::Undef, |r| f(&r))));
    }
    // Asked for by those who work with expressions by their symbols.
    for (n, m) in [("match", "match"), ("matchAll", "matchAll"), ("replace", "replace"), ("search", "search"), ("split", "split")] {
        let Some((_, k)) = known_symbols().find(|x| x.0 == n) else { continue };
        let f = it.native(&format!("[Symbol.{n}]"), 1, move |it, this, a| {
            let s: Value = it.to_text(&arg(a, 0))?.into();
            let f = it.get(&s, Key::from(m))?;
            it.call(&f, &s, &[this.clone(), arg(a, 1)])
        });
        p.borrow_mut().props.put(k, QUIET, f.into());
    }
}

fn this_number(it: &mut Interp, v: &Value) -> R<f64> {
    match v {
        Value::Num(n) => Ok(*n),
        Value::Obj(o) => match &o.borrow().kind {
            Kind::Boxed(Value::Num(n)) => Ok(*n),
            _ => Err(it.type_error("this is no number")),
        },
        _ => Err(it.type_error("this is no number")),
    }
}

fn precision(x: f64, p: usize) -> String {
    if x == 0.0 {
        return format!("{:.*}", p - 1, 0.0);
    }
    // Rounded first: the exponent is that of the result.
    let s = format!("{:.*e}", p - 1, x);
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    if e < -6 || e >= p as i32 { format!("{m}e{}{}", if e < 0 { "-" } else { "+" }, e.abs()) } else { fixed(x, (p as i32 - 1 - e).max(0) as usize) }
}

/// With so many digits after the point; halves go up as elsewhere.
fn fixed(x: f64, d: usize) -> String {
    let s = format!("{x:.d$}");
    // Halves that are exact are rounded to even here, and up there.
    let half = x.abs() * 10f64.powi(d as i32);
    if d < 16 && half.fract() == 0.5 && half < 1e15 {
        let up = (half.trunc() + 1.0) / 10f64.powi(d as i32);
        return format!("{}{up:.d$}", if x < 0.0 { "-" } else { "" });
    }
    s
}

/// A number with another base than ten.
fn based(x: f64, r: u32) -> String {
    let (mut n, mut f) = (x.abs().trunc(), x.abs().fract());
    let mut s = Vec::new();
    loop {
        s.push(std::char::from_digit((n % r as f64) as u32, r).unwrap_or('0'));
        n = (n / r as f64).trunc();
        if n == 0.0 {
            break;
        }
    }
    if x < 0.0 {
        s.push('-');
    }
    let mut s: String = s.iter().rev().collect();
    if f > 0.0 {
        s.push('.');
        let mut left = f64::EPSILON * x.abs().max(f64::MIN_POSITIVE) / 2.0;
        while f > left && s.len() < 1100 {
            f *= r as f64;
            left *= r as f64;
            let d = if 1.0 - f.fract() < left { f.round() } else { f.trunc() };
            s.push(std::char::from_digit((d as u32).min(r - 1), r).unwrap_or('0'));
            f = (f - d).max(0.0);
        }
    }
    s
}

fn parse_int(s: &str, radix: i32) -> f64 {
    let t = s.trim_start_matches(is_space);
    let (neg, t) = match t.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if radix != 0 && !(2..=36).contains(&radix) {
        return f64::NAN;
    }
    let hex = (radix == 0 || radix == 16) && (t.starts_with("0x") || t.starts_with("0X"));
    let (t, r) = if hex { (&t[2..], 16) } else { (t, if radix == 0 { 10 } else { radix as u32 }) };
    let e = t.find(|c: char| !c.is_digit(r)).unwrap_or(t.len());
    if e == 0 {
        return f64::NAN;
    }
    let v = if r == 10 { t[..e].parse().unwrap_or(f64::NAN) } else { t[..e].chars().fold(0.0, |v, c| v * r as f64 + c.to_digit(r).unwrap_or(0) as f64) };
    if neg { -v } else { v }
}

fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(is_space);
    let b = t.as_bytes();
    let mut i = matches!(b.first(), Some(b'+' | b'-')) as usize;
    if t[i..].starts_with("Infinity") {
        return if b[0] == b'-' { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let a = digits(i);
    let mut any = a > i;
    i = a;
    if b.get(i) == Some(&b'.') {
        let e = digits(i + 1);
        any |= e > i + 1;
        i = e;
    }
    if !any {
        return f64::NAN;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let from = i + 1 + matches!(b.get(i + 1), Some(b'+' | b'-')) as usize;
        let e = digits(from);
        if e > from {
            i = e;
        }
    }
    t[..i].parse().unwrap_or(f64::NAN)
}

fn numbers(it: &mut Interp) {
    let p = it.p.number.clone();
    let c = it.class("Number", 1, &p, |it, _, a| {
        let new = it.is_new();
        let v = match a.first() {
            None => 0.0,
            Some(v) => match it.numeric(v)? {
                Value::BigInt(b) => b.to_f64(),
                v => v.to_num(),
            },
        };
        if new { it.to_object(&v.into()).map(Value::Obj) } else { Ok(v.into()) }
    });
    for (n, v) in [("MAX_SAFE_INTEGER", 9007199254740991.0), ("MIN_SAFE_INTEGER", -9007199254740991.0), ("MAX_VALUE", f64::MAX), ("MIN_VALUE", 5e-324), ("EPSILON", f64::EPSILON), ("POSITIVE_INFINITY", f64::INFINITY), ("NEGATIVE_INFINITY", f64::NEG_INFINITY), ("NaN", f64::NAN)] {
        c.borrow_mut().props.put(Key::from(n), 0, v.into());
    }
    type Ask = fn(f64) -> bool;
    let l: [(&str, Ask); 4] = [("isNaN", f64::is_nan), ("isFinite", f64::is_finite), ("isInteger", |n| n.is_finite() && n == n.trunc()), ("isSafeInteger", |n| n == n.trunc() && n.abs() <= 9007199254740991.0)];
    for (n, f) in l {
        it.method(&c, n, 1, move |_, _, a| Ok(matches!(arg(a, 0), Value::Num(n) if f(n)).into()));
    }
    let g = it.global.clone();
    it.method(&g, "isNaN", 1, |it, _, a| Ok(it.to_number(&arg(a, 0))?.is_nan().into()));
    it.method(&g, "isFinite", 1, |it, _, a| Ok(it.to_number(&arg(a, 0))?.is_finite().into()));
    it.method(&g, "parseInt", 2, |it, _, a| {
        if let Value::Num(n) = arg(a, 0) {
            if n.abs() < 1e15 && n.abs() >= 1.0 && arg(a, 1).is_undef() {
                return Ok(n.trunc().into());
            }
        }
        let s = it.to_text(&arg(a, 0))?;
        let r = int32(it.to_number(&arg(a, 1))?);
        Ok(parse_int(&s, r).into())
    });
    it.method(&g, "parseFloat", 1, |it, _, a| {
        let s = it.to_text(&arg(a, 0))?;
        Ok(parse_float(&s).into())
    });
    for n in ["parseInt", "parseFloat"] {
        let f = g.borrow().props.get(Key::from(n)).map(|p| p.1.clone());
        c.borrow_mut().props.put(Key::from(n), QUIET, f.unwrap_or_default());
    }
    const LEFT: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";
    for (n, more) in [("encodeURIComponent", ""), ("encodeURI", ";/?:@&=+$,#")] {
        it.method(&g, n, 1, move |it, _, a| {
            let s = it.to_text(&arg(a, 0))?;
            let mut out = String::with_capacity(s.len());
            for c in s.chars() {
                if (0x10D800..0x10E000).contains(&(c as u32)) {
                    return Err(it.error("URIError", "URI malformed"));
                }
                if LEFT.contains(c) || more.contains(c) {
                    out.push(c);
                } else {
                    c.encode_utf8(&mut [0; 4]).bytes().for_each(|b| out.push_str(&format!("%{b:02X}")));
                }
            }
            Ok(out.into())
        });
    }
    for (n, keep) in [("decodeURIComponent", ""), ("decodeURI", ";/?:@&=+$,#")] {
        it.method(&g, n, 1, move |it, _, a| {
            let s = it.to_text(&arg(a, 0))?;
            let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
            while i < b.len() {
                if b[i] == b'%' {
                    let v = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok());
                    let Some(v) = v else { return Err(it.error("URIError", "URI malformed")) };
                    if v < 128 && keep.contains(v as char) { out.extend(&b[i..i + 3]) } else { out.push(v) }
                    i += 3;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            match String::from_utf8(out) {
                Ok(s) => Ok(s.into()),
                Err(_) => Err(it.error("URIError", "URI malformed")),
            }
        });
    }
    it.method(&g, "escape", 1, |it, _, a| {
        let s = it.to_text(&arg(a, 0))?;
        let mut out = String::new();
        for u in s.units() {
            match *u {
                u if u < 128 && ((u as u8).is_ascii_alphanumeric() || b"@*_+-./".contains(&(u as u8))) => out.push(u as u8 as char),
                u if u < 256 => out.push_str(&format!("%{u:02X}")),
                u => out.push_str(&format!("%u{u:04X}")),
            }
        }
        Ok(out.into())
    });
    it.method(&g, "unescape", 1, |it, _, a| {
        let s = it.to_text(&arg(a, 0))?;
        let (u, mut out, mut i) = (s.units(), Vec::new(), 0);
        let hex = |r: std::ops::Range<usize>| u.get(r).and_then(|h| u16::from_str_radix(&String::from_utf16_lossy(h), 16).ok());
        while i < u.len() {
            let (v, n) = if u[i] == b'%' as u16 && u.get(i + 1) == Some(&(b'u' as u16)) { (hex(i + 2..i + 6), 6) } else if u[i] == b'%' as u16 { (hex(i + 1..i + 3), 3) } else { (None, 1) };
            out.push(v.unwrap_or(u[i]));
            i += if v.is_some() { n } else { 1 };
        }
        Ok(Str::from_units(&out).into())
    });
    it.method(&p, "toString", 1, |it, this, a| {
        let n = this_number(it, this)?;
        let r = if arg(a, 0).is_undef() { 10.0 } else { it.to_int(&arg(a, 0))? };
        if !(2.0..=36.0).contains(&r) {
            return Err(it.error("RangeError", "toString() radix must be between 2 and 36"));
        }
        Ok(if r == 10.0 || !n.is_finite() { Value::Num(n).text().into() } else { based(n, r as u32).into() })
    });
    it.method(&p, "valueOf", 0, |it, this, _| Ok(this_number(it, this)?.into()));
    it.method(&p, "toFixed", 1, |it, this, a| {
        let n = this_number(it, this)?;
        let d = it.to_int(&arg(a, 0))?;
        if !(0.0..=100.0).contains(&d) {
            return Err(it.error("RangeError", "toFixed() digits argument must be between 0 and 100"));
        }
        Ok(if !n.is_finite() || n.abs() >= 1e21 { number_text(n) } else { fixed(n, d as usize) }.into())
    });
    it.method(&p, "toPrecision", 1, |it, this, a| {
        let n = this_number(it, this)?;
        if arg(a, 0).is_undef() || !n.is_finite() {
            return Ok(number_text(n).into());
        }
        let d = it.to_int(&arg(a, 0))?;
        if !(1.0..=100.0).contains(&d) {
            return Err(it.error("RangeError", "toPrecision() argument must be between 1 and 100"));
        }
        Ok(precision(n, d as usize).into())
    });
    it.method(&p, "toExponential", 1, |it, this, a| {
        let n = this_number(it, this)?;
        let d = it.to_int(&arg(a, 0))?.clamp(0.0, 100.0) as usize;
        if !n.is_finite() {
            return Ok(number_text(n).into());
        }
        let s = if arg(a, 0).is_undef() { format!("{n:e}") } else { format!("{n:.d$e}") };
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        Ok(format!("{m}e{}{e}", if e.starts_with('-') { "" } else { "+" }).into())
    });
    let p = it.p.bigint.clone();
    let c = it.class("BigInt", 1, &p, |it, _, a| {
        if it.is_new() {
            return Err(it.type_error("BigInt is not a constructor"));
        }
        let v = it.primitive(&arg(a, 0), "number")?;
        let b = match &v {
            Value::BigInt(_) => return Ok(v),
            Value::Num(n) => match BigInt::from_f64(*n) {
                Some(b) if *n == n.trunc() => Some(b),
                _ => return Err(it.error("RangeError", &format!("The number {} cannot be converted to a BigInt because it is not an integer", number_text(*n)))),
            },
            Value::Bool(b) => Some(BigInt::from_i64(*b as i64)),
            Value::Str(s) => BigInt::parse(s),
            _ => return Err(it.type_error(&format!("Cannot convert {} to a BigInt", v.text()))),
        };
        match b {
            Some(b) => Ok(Value::BigInt(Rc::new(b))),
            None => Err(it.error("SyntaxError", &format!("Cannot convert {} to a BigInt", v.text()))),
        }
    });
    for (n, signed) in [("asIntN", true), ("asUintN", false)] {
        it.method(&c, n, 2, move |it, _, a| {
            let Value::BigInt(b) = arg(a, 1) else { return Err(it.type_error("Cannot convert the value to a BigInt")) };
            let bits = it.to_int(&arg(a, 0))?.max(0.0) as usize;
            let v = if signed { Some(b.as_int_n(bits)) } else { b.as_uint_n(bits) };
            v.map(|v| Value::BigInt(Rc::new(v))).ok_or_else(|| it.error("RangeError", "Maximum BigInt size exceeded"))
        });
    }
    let own = |it: &mut Interp, v: &Value| match v {
        Value::BigInt(b) => Ok(b.clone()),
        Value::Obj(o) => match &o.borrow().kind {
            Kind::Boxed(Value::BigInt(b)) => Ok(b.clone()),
            _ => Err(it.type_error("this is no BigInt")),
        },
        _ => Err(it.type_error("this is no BigInt")),
    };
    it.method(&p, "toString", 0, move |it, this, a| {
        let r = if arg(a, 0).is_undef() { 10.0 } else { it.to_int(&arg(a, 0))? };
        Ok(own(it, this)?.to_string_radix(r.clamp(2.0, 36.0) as u32).into())
    });
    it.method(&p, "toLocaleString", 0, move |it, this, _| Ok(grouped(&own(it, this)?.to_string_radix(10), ",").into()));
    it.method(&p, "valueOf", 0, move |it, this, _| Ok(Value::BigInt(own(it, this)?)));
    p.borrow_mut().props.put(TO_STRING_TAG, CHANGE, "BigInt".into());
}

fn math(it: &mut Interp) {
    let m = it.object();
    it.put_global("Math", m.clone());
    m.borrow_mut().props.put(TO_STRING_TAG, CHANGE, "Math".into());
    use std::f64::consts::*;
    for (n, v) in [("PI", PI), ("E", E), ("LN2", LN_2), ("LN10", LN_10), ("LOG2E", LOG2_E), ("LOG10E", LOG10_E), ("SQRT2", SQRT_2), ("SQRT1_2", FRAC_1_SQRT_2)] {
        m.borrow_mut().props.put(Key::from(n), 0, v.into());
    }
    type One = fn(f64) -> f64;
    let l: [(&str, One); 29] = [
        ("abs", f64::abs),
        ("floor", f64::floor),
        ("ceil", f64::ceil),
        ("round", |x| if x.abs() < 4503599627370496.0 { let r = (x + 0.5).floor(); if x + 0.5 - x != 0.5 && r - x > 0.5 { r - 1.0 } else if r == 0.0 && x < 0.0 { -0.0 } else { r } } else { x }),
        ("trunc", f64::trunc),
        ("sign", |x| if x == 0.0 || x.is_nan() { x } else { x.signum() }),
        ("sqrt", f64::sqrt),
        ("cbrt", f64::cbrt),
        ("exp", f64::exp),
        ("expm1", f64::exp_m1),
        ("log", f64::ln),
        ("log2", f64::log2),
        ("log10", f64::log10),
        ("log1p", f64::ln_1p),
        ("sin", f64::sin),
        ("cos", f64::cos),
        ("tan", f64::tan),
        ("asin", f64::asin),
        ("acos", f64::acos),
        ("atan", f64::atan),
        ("sinh", f64::sinh),
        ("cosh", f64::cosh),
        ("tanh", f64::tanh),
        ("asinh", f64::asinh),
        ("acosh", f64::acosh),
        ("atanh", f64::atanh),
        ("fround", |x| x as f32 as f64),
        ("clz32", |x| (int32(x) as u32).leading_zeros() as f64),
        ("f16round", |x| x as f32 as f64),
    ];
    for (n, f) in l {
        it.method(&m, n, 1, move |it, _, a| {
            let x = if let Some(Value::Num(n)) = a.first() { *n } else { it.to_number(&arg(a, 0))? };
            Ok(f(x).into())
        });
    }
    it.method(&m, "atan2", 2, |it, _, a| Ok(it.to_number(&arg(a, 0))?.atan2(it.to_number(&arg(a, 1))?).into()));
    it.method(&m, "pow", 2, |it, _, a| Ok(number(Bin::Exp, it.to_number(&arg(a, 0))?, it.to_number(&arg(a, 1))?).into()));
    it.method(&m, "imul", 2, |it, _, a| Ok((int32(it.to_number(&arg(a, 0))?).wrapping_mul(int32(it.to_number(&arg(a, 1))?)) as f64).into()));
    it.method(&m, "hypot", 2, |it, _, a| {
        let l = a.iter().map(|v| it.to_number(v)).collect::<R<Vec<_>>>()?;
        Ok(match l[..] {
            [x, y] => x.hypot(y),
            _ => l.iter().map(|v| v * v).sum::<f64>().sqrt(),
        }
        .into())
    });
    for (n, max) in [("max", true), ("min", false)] {
        it.method(&m, n, 2, move |it, _, a| {
            let mut r = if max { f64::NEG_INFINITY } else { f64::INFINITY };
            for v in a {
                let x = if let Value::Num(n) = v { *n } else { it.to_number(v)? };
                r = if x.is_nan() || r.is_nan() { f64::NAN } else if max { if x > r || x == r && !x.is_sign_negative() { x } else { r } } else if x < r || x == r && x.is_sign_negative() { x } else { r };
            }
            Ok(r.into())
        });
    }
    it.method(&m, "random", 0, |it, _, _| {
        let mut x = it.random.get();
        if x == 0 {
            x = (date::now_ms() * 1000.0) as u64 ^ 0x9E37_79B9_7F4A_7C15;
        }
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        it.random.set(x);
        Ok(((x >> 11) as f64 / (1u64 << 53) as f64).into())
    });
}

// ---------------------------------------------------------------------------
// JSON

struct JsonIn<'a> {
    s: &'a str,
    i: usize,
    depth: u32,
}

impl JsonIn<'_> {
    fn space(&mut self) -> u8 {
        let b = self.s.as_bytes();
        while matches!(b.get(self.i), Some(b' ' | b'\n' | b'\t' | b'\r')) {
            self.i += 1;
        }
        b.get(self.i).copied().unwrap_or(0)
    }

    fn odd(&self, it: &mut Interp) -> Value {
        match self.s.get(self.i..).and_then(|s| s.chars().next()) {
            Some(c) => it.error("SyntaxError", &format!("Unexpected token '{c}', \"{}\" is not valid JSON", self.s.chars().take(20).collect::<String>())),
            None => it.error("SyntaxError", "Unexpected end of JSON input"),
        }
    }

    fn text(&mut self, it: &mut Interp) -> R<Str> {
        self.i += 1;
        let from = self.i;
        let b = self.s.as_bytes();
        while let Some(c) = b.get(self.i) {
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(self.s[from..self.i - 1].into());
                }
                b'\\' => break,
                0..=31 => return Err(it.error("SyntaxError", "Bad control character in string literal in JSON")),
                _ => self.i += 1,
            }
        }
        let mut out: Vec<u16> = self.s[from..self.i].encode_utf16().collect();
        while let Some(c) = self.s[self.i..].chars().next() {
            self.i += c.len_utf8();
            match c {
                '"' => return Ok(Str::from_units(&out)),
                '\\' => {
                    let e = b.get(self.i).copied().unwrap_or(0);
                    self.i += 1;
                    out.push(match e {
                        b'"' | b'\\' | b'/' => e as u16,
                        b'n' => 10,
                        b't' => 9,
                        b'r' => 13,
                        b'b' => 8,
                        b'f' => 12,
                        b'u' => {
                            let Some(v) = self.s.get(self.i..self.i + 4).and_then(|h| u16::from_str_radix(h, 16).ok()) else { return Err(it.error("SyntaxError", "Bad Unicode escape in JSON")) };
                            self.i += 4;
                            v
                        }
                        _ => return Err(it.error("SyntaxError", "Bad escaped character in JSON")),
                    });
                }
                c if (c as u32) < 32 => return Err(it.error("SyntaxError", "Bad control character in string literal in JSON")),
                c => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
        Err(it.error("SyntaxError", "Unterminated string in JSON"))
    }

    fn value(&mut self, it: &mut Interp) -> R {
        self.depth += 1;
        if self.depth > 2000 {
            return Err(it.error("RangeError", "Maximum call stack size exceeded"));
        }
        let v = match self.space() {
            b'"' => self.text(it)?.into(),
            b'{' => {
                self.i += 1;
                let o = it.object();
                if self.space() == b'}' {
                    self.i += 1;
                } else {
                    loop {
                        if self.space() != b'"' {
                            return Err(self.odd(it));
                        }
                        let k = Key::of(&self.text(it)?);
                        if self.space() != b':' {
                            return Err(self.odd(it));
                        }
                        self.i += 1;
                        let v = self.value(it)?;
                        o.borrow_mut().props.put(k, OPEN, v);
                        match self.space() {
                            b',' => self.i += 1,
                            b'}' => break self.i += 1,
                            _ => return Err(self.odd(it)),
                        }
                    }
                }
                o.into()
            }
            b'[' => {
                self.i += 1;
                let mut l = Vec::new();
                if self.space() == b']' {
                    self.i += 1;
                } else {
                    loop {
                        l.push(self.value(it)?);
                        match self.space() {
                            b',' => self.i += 1,
                            b']' => break self.i += 1,
                            _ => return Err(self.odd(it)),
                        }
                    }
                }
                it.array(l)
            }
            b'-' | b'0'..=b'9' => {
                let b = self.s.as_bytes();
                let from = self.i;
                while matches!(b.get(self.i), Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')) {
                    self.i += 1;
                }
                let t = &self.s[from..self.i];
                let d = t.trim_start_matches('-');
                let odd = d.starts_with('0') && d.as_bytes().get(1).is_some_and(u8::is_ascii_digit) || t.ends_with('.') || d.starts_with('.') || t.contains(".e") || t.contains(".E");
                match t.parse::<f64>() {
                    Ok(n) if !odd => n.into(),
                    _ => {
                        self.i = from;
                        return Err(self.odd(it));
                    }
                }
            }
            _ => {
                let (v, n) = if self.s[self.i..].starts_with("true") { (true.into(), 4) } else if self.s[self.i..].starts_with("false") { (false.into(), 5) } else if self.s[self.i..].starts_with("null") { (Value::Null, 4) } else { return Err(self.odd(it)) };
                self.i += n;
                v
            }
        };
        self.depth -= 1;
        Ok(v)
    }
}

pub fn json_quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{C}' => out.push_str("\\f"),
            c if (c as u32) < 32 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (0x10D800..0x10E000).contains(&(c as u32)) => out.push_str(&format!("\\u{:04x}", c as u32 - 0x100000)),
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonOut {
    replace: Value,
    only: Option<Vec<Key>>,
    gap: String,
    open: Vec<ObjRc>,
    out: String,
}

impl JsonOut {
    /// Whether there was something to write.
    fn put(&mut self, it: &mut Interp, holder: &Value, k: Key, mut v: Value, indent: &str) -> R<bool> {
        if matches!(v, Value::Obj(_) | Value::BigInt(_)) {
            let f = it.get(&v, key::TO_JSON)?;
            if f.is_callable() {
                v = it.call(&f, &v, &[k.value()])?;
            }
        }
        if self.replace.is_callable() {
            let f = self.replace.clone();
            v = it.call(&f, holder, &[k.value(), v])?;
        }
        if let Value::Obj(o) = &v {
            let inner = if let Kind::Boxed(b) = &o.borrow().kind { Some(b.clone()) } else { None };
            v = inner.unwrap_or(v);
        }
        match &v {
            Value::Null => self.out.push_str("null"),
            Value::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
            Value::Num(n) => self.out.push_str(&if n.is_finite() { number_text(*n) } else { "null".into() }),
            Value::Str(s) => json_quote(&mut self.out, s),
            Value::BigInt(_) => return Err(it.type_error("Do not know how to serialize a BigInt")),
            Value::Obj(o) if !o.borrow().is_callable() => {
                if self.open.iter().any(|x| Rc::ptr_eq(x, o)) {
                    return Err(it.type_error("Converting circular structure to JSON"));
                }
                if self.open.len() > 2000 {
                    return Err(it.error("RangeError", "Maximum call stack size exceeded"));
                }
                self.open.push(o.clone());
                let list = matches!(o.borrow().kind, Kind::Array(_)) || matches!(&o.borrow().kind, Kind::Proxy(t, _) if matches!(t.borrow().kind, Kind::Array(_)));
                let inner = format!("{indent}{}", self.gap);
                let mut any = false;
                self.out.push(if list { '[' } else { '{' });
                let n = if list { it.length_of(&v)? } else { 0 };
                let keys = if list { Vec::new() } else { match &self.only { Some(l) => l.clone(), None => it.listed(o)? } };
                for i in 0..n.max(keys.len()) {
                    let k = if list { Key::index(i as u32) } else { keys[i] };
                    let x = it.get(&v, k)?;
                    let back = self.out.len();
                    if any {
                        self.out.push(',');
                    }
                    if !self.gap.is_empty() {
                        self.out.push('\n');
                        self.out.push_str(&inner);
                    }
                    if !list {
                        json_quote(&mut self.out, &k.text());
                        self.out.push_str(if self.gap.is_empty() { ":" } else { ": " });
                    }
                    if self.put(it, &v, k, x, &inner)? {
                        any = true;
                    } else if list {
                        self.out.push_str("null");
                        any = true;
                    } else {
                        self.out.truncate(back);
                    }
                }
                if any && !self.gap.is_empty() {
                    self.out.push('\n');
                    self.out.push_str(indent);
                }
                self.out.push(if list { ']' } else { '}' });
                self.open.pop();
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

impl Interp {
    pub fn json_parse(&mut self, s: &str) -> R {
        let mut p = JsonIn { s, i: 0, depth: 0 };
        let v = p.value(self)?;
        if p.space() != 0 || p.i < s.len() {
            return Err(p.odd(self));
        }
        Ok(v)
    }

    pub fn json_text(&mut self, v: &Value) -> R<Option<String>> {
        let mut o = JsonOut { replace: Value::Undef, only: None, gap: String::new(), open: Vec::new(), out: String::new() };
        Ok(o.put(self, &Value::Undef, key::EMPTY, v.clone(), "")?.then_some(o.out))
    }

    fn revive(&mut self, f: &Value, holder: &Value, k: Key) -> R {
        let v = self.get(holder, k)?;
        if let Value::Obj(o) = &v {
            for k in self.listed(o)? {
                let x = self.revive(f, &v, k)?;
                if x.is_undef() { self.delete(o, k)?; } else { self.define(o, k, OPEN, x)?; }
            }
        }
        self.call(f, holder, &[k.value(), v])
    }
}

fn json(it: &mut Interp) {
    let j = it.object();
    it.put_global("JSON", j.clone());
    j.borrow_mut().props.put(TO_STRING_TAG, CHANGE, "JSON".into());
    it.method(&j, "parse", 2, |it, _, a| {
        let s = it.to_text(&arg(a, 0))?;
        let v = it.json_parse(&s)?;
        if !arg(a, 1).is_callable() {
            return Ok(v);
        }
        let holder = it.record([(key::EMPTY, v)]);
        it.revive(&arg(a, 1), &holder, key::EMPTY)
    });
    it.method(&j, "stringify", 3, |it, _, a| {
        let only = match arg(a, 1) {
            l @ Value::Obj(_) if !l.is_callable() => Some(it.items(&l)?.iter().map(|k| it.key(k)).collect::<R<Vec<_>>>()?),
            _ => None,
        };
        let gap = match it.primitive(&arg(a, 2), "number")? {
            Value::Num(n) => " ".repeat(n.clamp(0.0, 10.0) as usize),
            Value::Str(s) => s.chars().take(10).collect(),
            _ => String::new(),
        };
        let mut o = JsonOut { replace: arg(a, 1), only, gap, open: Vec::new(), out: String::new() };
        let holder = if o.replace.is_callable() { it.record([(key::EMPTY, arg(a, 0))]) } else { Value::Undef };
        Ok(if o.put(it, &holder, key::EMPTY, arg(a, 0), "")? { o.out.into() } else { Value::Undef })
    });
}

// ---------------------------------------------------------------------------
// Dates

fn time_of(it: &mut Interp, v: &Value) -> R<f64> {
    if let Value::Obj(o) = v {
        if let Kind::Date(t) = &o.borrow().kind {
            return Ok(*t);
        }
    }
    Err(it.type_error("this is not a Date object."))
}

fn whole(p: date::Parts) -> [f64; 7] {
    [p.year, p.month, p.day, p.hour, p.min, p.sec, p.ms].map(|v| v as f64)
}

fn clip(t: f64) -> f64 {
    if t.is_finite() && t.abs() <= 8.64e15 { t.trunc() + 0.0 } else { f64::NAN }
}

impl Interp {
    pub fn now(&self) -> f64 {
        (date::now_ms() + self.ahead).floor()
    }

    /// Year, month, day and so on as arguments.
    fn fields_of(&mut self, a: &[Value]) -> R<[f64; 7]> {
        let mut f = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        for (i, v) in a.iter().take(7).enumerate() {
            f[i] = self.to_number(v)?.trunc();
        }
        if (0.0..100.0).contains(&f[0]) {
            f[0] += 1900.0;
        }
        Ok(f)
    }
}

fn dates(it: &mut Interp) {
    let p = it.p.date.clone();
    let proto = p.clone();
    let c = it.class("Date", 7, &p, move |it, _, a| {
        if !it.is_new() {
            return Ok(date::to_string(it.now()).into());
        }
        let t = match a {
            [] => it.now().trunc(),
            [v] => {
                if let (Value::Obj(o), true) = (v, time_of(it, v).is_ok()) {
                    let k = &o.borrow().kind;
                    if let Kind::Date(t) = k { *t } else { f64::NAN }
                } else {
                    match it.primitive(v, "default")? {
                        Value::Str(s) => date::parse(&s),
                        v => clip(it.to_number(&v)?),
                    }
                }
            }
            a => {
                let f = it.fields_of(a)?;
                if f.iter().any(|v| !v.is_finite()) { f64::NAN } else { clip(date::make_local(f[0], f[1], f[2], f[3], f[4], f[5], f[6])) }
            }
        };
        Ok(make(Kind::Date(t), "Date", Some(proto.clone())).into())
    });
    it.method(&c, "now", 0, |it, _, _| Ok(it.now().trunc().into()));
    it.method(&c, "parse", 1, |it, _, a| Ok(date::parse(&it.to_text(&arg(a, 0))?).into()));
    it.method(&c, "UTC", 7, |it, _, a| {
        let f = it.fields_of(a)?;
        Ok(if f.iter().any(|v| !v.is_finite()) { f64::NAN } else { clip(date::make(f[0], f[1], f[2], f[3], f[4], f[5], f[6])) }.into())
    });
    let names = ["FullYear", "Month", "Date", "Hours", "Minutes", "Seconds", "Milliseconds"];
    for utc in [false, true] {
        let mid = if utc { "UTC" } else { "" };
        let split = move |t: f64| if utc { date::parts(t) } else { date::local_parts(t) };
        for (i, n) in names.iter().enumerate() {
            it.method(&p, &format!("get{mid}{n}"), 0, move |it, this, _| Ok(split(time_of(it, this)?).map_or(f64::NAN, |p| whole(p)[i]).into()));
            it.method(&p, &format!("set{mid}{n}"), 1, move |it, this, a| {
                let t = time_of(it, this)?;
                let mut f = split(if t.is_nan() && i == 0 { 0.0 } else { t }).map_or([f64::NAN; 7], whole);
                // What stands after it may be given too, within date or time.
                let most = if i < 3 { 3 - i } else { 7 - i };
                for (j, v) in a.iter().take(most).enumerate() {
                    f[i + j] = it.to_number(v)?.trunc();
                }
                let t = if a.is_empty() || f.iter().any(|v| !v.is_finite()) {
                    f64::NAN
                } else if utc {
                    clip(date::make(f[0], f[1], f[2], f[3], f[4], f[5], f[6]))
                } else {
                    clip(date::make_local(f[0], f[1], f[2], f[3], f[4], f[5], f[6]))
                };
                set_time(this, t);
                Ok(t.into())
            });
        }
        it.method(&p, &format!("get{mid}Day"), 0, move |it, this, _| Ok(split(time_of(it, this)?).map_or(f64::NAN, |p| p.wday as f64).into()));
    }
    it.method(&p, "getYear", 0, |it, this, _| Ok(date::local_parts(time_of(it, this)?).map_or(f64::NAN, |p| p.year as f64 - 1900.0).into()));
    for n in ["getTime", "valueOf"] {
        it.method(&p, n, 0, |it, this, _| Ok(time_of(it, this)?.into()));
    }
    it.method(&p, "setTime", 1, |it, this, a| {
        time_of(it, this)?;
        let t = clip(it.to_number(&arg(a, 0))?);
        set_time(this, t);
        Ok(t.into())
    });
    it.method(&p, "getTimezoneOffset", 0, |it, this, _| {
        let t = time_of(it, this)?;
        Ok((0.0 - date::local_offset(t) / 60000.0).into())
    });
    type Text = fn(f64) -> String;
    let l: [(&str, Text); 5] = [("toString", date::to_string), ("toDateString", date::to_date_string), ("toTimeString", date::to_time_string), ("toUTCString", date::to_utc_string), ("toGMTString", date::to_utc_string)];
    for (n, f) in l {
        it.method(&p, n, 0, move |it, this, _| {
            let t = time_of(it, this)?;
            Ok(if t.is_nan() { "Invalid Date".into() } else { f(t).into() })
        });
    }
    it.method(&p, "toISOString", 0, |it, this, _| {
        let t = time_of(it, this)?;
        date::to_iso(t).map(Value::from).ok_or_else(|| it.error("RangeError", "Invalid time value"))
    });
    it.method(&p, "toJSON", 1, |it, this, _| {
        let v = it.primitive(this, "number")?;
        if matches!(v, Value::Num(n) if !n.is_finite()) {
            return Ok(Value::Null);
        }
        let f = it.get(this, Key::from("toISOString"))?;
        it.call(&f, this, &[])
    });
    for (n, day, time) in [("toLocaleString", true, true), ("toLocaleDateString", true, false), ("toLocaleTimeString", false, true)] {
        it.method(&p, n, 0, move |it, this, a| {
            let t = time_of(it, this)?;
            let f = DateStyle::new(it, &arg(a, 0), &arg(a, 1), day, time)?;
            Ok(f.text(t).into())
        });
    }
    let f = it.native("[Symbol.toPrimitive]", 1, |it, this, a| {
        let number = arg(a, 0).text().starts_with("number");
        for n in if number { [key::VALUE_OF, key::TO_STRING] } else { [key::TO_STRING, key::VALUE_OF] } {
            let f = it.get(this, n)?;
            if f.is_callable() {
                let v = it.call(&f, this, &[])?;
                if !matches!(v, Value::Obj(_)) {
                    return Ok(v);
                }
            }
        }
        Err(it.type_error("Cannot convert object to primitive value"))
    });
    p.borrow_mut().props.put(TO_PRIMITIVE, CHANGE, f.into());
}

fn set_time(v: &Value, t: f64) {
    if let Value::Obj(o) = v {
        if let Kind::Date(x) = &mut o.borrow_mut().kind {
            *x = t;
        }
    }
}

// ---------------------------------------------------------------------------
// Intl

/// Digits in groups of three.
fn grouped(digits: &str, sep: &str) -> String {
    let (sign, d) = digits.strip_prefix('-').map_or(("", digits), |d| ("-", d));
    let mut out = String::from(sign);
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push_str(sep);
        }
        out.push(c);
    }
    out
}

/// What stands between groups and before parts, by language.
fn marks(locale: &str) -> (&'static str, &'static str) {
    match locale.split(['-', '_']).next().unwrap_or("en") {
        "de" | "es" | "it" | "nl" | "pt" | "tr" | "id" | "da" | "el" => (".", ","),
        "fr" => ("\u{202F}", ","),
        "ru" | "uk" | "uz" | "pl" | "cs" | "sv" | "nb" | "no" | "fi" | "kk" | "ky" | "bg" | "hu" | "sk" => ("\u{A0}", ","),
        _ => (",", "."),
    }
}

struct NumberStyle {
    locale: String,
    style: String,
    currency: String,
    display: String,
    least: usize,
    most: usize,
    digits: Option<(usize, usize)>,
    group: bool,
    compact: bool,
    unit: String,
    sign: String,
    whole: usize,
}

fn locale_of(it: &mut Interp, v: &Value) -> R<String> {
    let v = if let Value::Obj(_) = v { it.elem(v, &0.0.into())? } else { v.clone() };
    Ok(if v.is_nullish() { "en-US".into() } else { v.to_str() })
}

fn option(it: &mut Interp, o: &Value, n: &str) -> R<Option<Value>> {
    if o.is_nullish() {
        return Ok(None);
    }
    Ok(Some(it.get(o, Key::from(n))?).filter(|v| !v.is_undef()))
}

impl NumberStyle {
    fn new(it: &mut Interp, l: &Value, o: &Value) -> R<NumberStyle> {
        let text = |it: &mut Interp, n: &str| -> R<String> { Ok(option(it, o, n)?.map_or(String::new(), |v| v.to_str())) };
        let style = text(it, "style")?;
        let currency = text(it, "currency")?.to_uppercase();
        let compact = text(it, "notation")? == "compact";
        let count = |it: &mut Interp, n: &str| -> R<Option<usize>> { Ok(option(it, o, n)?.map(|v| v.to_num().clamp(0.0, 100.0) as usize)) };
        let (least, most) = (count(it, "minimumFractionDigits")?, count(it, "maximumFractionDigits")?);
        let usual = match &*style {
            "currency" if matches!(&*currency, "JPY" | "KRW" | "VND") => (0, 0),
            "currency" => (2, 2),
            "percent" => (0, 0),
            _ => (0, 3),
        };
        let least_or = least.unwrap_or(usual.0.min(most.unwrap_or(usual.0)));
        let digits = (count(it, "minimumSignificantDigits")?, count(it, "maximumSignificantDigits")?);
        Ok(NumberStyle {
            locale: locale_of(it, l)?,
            display: text(it, "currencyDisplay")?,
            unit: text(it, "unit")?,
            sign: text(it, "signDisplay")?,
            whole: count(it, "minimumIntegerDigits")?.unwrap_or(1),
            least: least_or,
            most: most.unwrap_or(usual.1.max(least_or)),
            digits: if digits.0.is_some() || digits.1.is_some() { Some((digits.0.unwrap_or(1), digits.1.unwrap_or(21))) } else if compact && least.is_none() && most.is_none() { Some((1, 2)) } else { None },
            group: option(it, o, "useGrouping")?.is_none_or(|v| v.truthy() && v.to_str() != "false"),
            style,
            currency,
            compact,
        })
    }

    fn text(&self, mut n: f64) -> String {
        let (sep, point) = marks(&self.locale);
        if n.is_nan() {
            return "NaN".into();
        }
        if self.style == "percent" {
            n *= 100.0;
        }
        let mut tail = "";
        if self.compact {
            for (v, t) in [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")] {
                if n.abs() >= v {
                    n /= v;
                    tail = t;
                    break;
                }
            }
        }
        let a = n.abs();
        let s = if a.is_infinite() {
            "∞".to_string()
        } else if let Some((lo, hi)) = self.digits {
            // As many as there are, but not less than the first number.
            let e = if a == 0.0 { 0 } else { format!("{:.*e}", hi.max(1) - 1, a).split_once('e').and_then(|x| x.1.parse::<i32>().ok()).unwrap_or(0) };
            let d = hi as i32 - 1 - e;
            if self.compact && a >= 100.0 {
                fixed(a, 0)
            } else {
                let s = if d >= 0 { fixed(a, d as usize) } else { fixed((a / 10f64.powi(-d)).round() * 10f64.powi(-d), 0) };
                let keep = (lo as i32 - 1 - e).max(0) as usize;
                cut_zeros(&s, keep)
            }
        } else {
            cut_zeros(&fixed(a, self.most), self.least)
        };
        let (i, f) = s.split_once('.').unwrap_or((&s, ""));
        let i = format!("{i:0>w$}", w = self.whole);
        let few = i.len() < 5 && matches!(self.locale.split('-').next(), Some("es" | "pt" | "pl"));
        let mut out = if self.group && !few { grouped(&i, sep) } else { i };
        if !f.is_empty() {
            out.push_str(point);
            out.push_str(f);
        }
        out.push_str(tail);
        match &*self.style {
            "percent" => out.push_str(if sep == "," { "%" } else { "\u{A0}%" }),
            "currency" => {
                let sign = match &*self.currency {
                    _ if self.display == "code" => format!("{}\u{A0}", self.currency),
                    "USD" => "$".into(),
                    "EUR" => "€".into(),
                    "GBP" => "£".into(),
                    "JPY" => "¥".into(),
                    "INR" => "₹".into(),
                    "KRW" => "₩".into(),
                    "RUB" if sep != "," => "₽".into(),
                    c => format!("{c}\u{A0}"),
                };
                out = if sep == "," { format!("{sign}{out}") } else { format!("{out}\u{A0}{}", sign.trim_end_matches('\u{A0}')) };
            }
            "unit" => {
                let u = match &*self.unit {
                    "kilometer" => " km",
                    "kilometer-per-hour" => " km/h",
                    "kilogram" => " kg",
                    "celsius" => "°C",
                    "percent" => "%",
                    "byte" => " byte",
                    "kilobyte" => " kB",
                    "megabyte" => " MB",
                    "liter" => " L",
                    _ => "",
                };
                out.push_str(u);
            }
            _ => {}
        }
        let zero = !s.bytes().any(|b| (b'1'..=b'9').contains(&b)) && a.is_finite();
        match &*self.sign {
            "never" => out,
            "always" => format!("{}{out}", if n < 0.0 { "-" } else { "+" }),
            "exceptZero" if !zero => format!("{}{out}", if n < 0.0 { "-" } else { "+" }),
            _ if n < 0.0 => format!("-{out}"),
            _ => out,
        }
    }
}

/// Without zeros at the end, but for so many digits.
fn cut_zeros(s: &str, keep: usize) -> String {
    let Some(p) = s.find('.') else { return s.into() };
    let mut e = s.len();
    while e > p + 1 + keep && s.as_bytes()[e - 1] == b'0' {
        e -= 1;
    }
    s[..if e == p + 1 { p } else { e }].into()
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

struct DateStyle {
    locale: String,
    utc: bool,
    twelve: bool,
    /// How each is written; empty when it is not.
    parts: [String; 7],
    zone: bool,
}

impl DateStyle {
    fn new(it: &mut Interp, l: &Value, o: &Value, day: bool, time: bool) -> R<DateStyle> {
        let locale = locale_of(it, l)?;
        let mut parts: [String; 7] = Default::default();
        for (i, n) in ["weekday", "year", "month", "day", "hour", "minute", "second"].iter().enumerate() {
            parts[i] = option(it, o, n)?.map_or(String::new(), |v| v.to_str());
        }
        let ds = option(it, o, "dateStyle")?.map_or(String::new(), |v| v.to_str());
        let ts = option(it, o, "timeStyle")?.map_or(String::new(), |v| v.to_str());
        let mut set = |l: &[(usize, &str)]| l.iter().for_each(|(i, s)| parts[*i] = s.to_string());
        match &*ds {
            "full" => set(&[(0, "long"), (1, "numeric"), (2, "long"), (3, "numeric")]),
            "long" => set(&[(1, "numeric"), (2, "long"), (3, "numeric")]),
            "medium" => set(&[(1, "numeric"), (2, "short"), (3, "numeric")]),
            "short" => set(&[(1, "2-digit"), (2, "numeric"), (3, "numeric")]),
            _ => {}
        }
        match &*ts {
            "short" => set(&[(4, "numeric"), (5, "2-digit")]),
            "" => {}
            _ => set(&[(4, "numeric"), (5, "2-digit"), (6, "2-digit")]),
        }
        let none = |r: std::ops::Range<usize>| parts[r].iter().all(String::is_empty);
        if day && none(0..4) && (none(4..7) || !time) {
            for i in 1..4 {
                parts[i] = "numeric".into();
            }
            if time {
                for i in 4..7 {
                    parts[i] = "numeric".into();
                }
            }
        } else if time && !day && none(4..7) {
            for i in 4..7 {
                parts[i] = "numeric".into();
            }
        }
        let zone = option(it, o, "timeZone")?.map_or(String::new(), |v| v.to_str());
        let twelve = match option(it, o, "hour12")? {
            Some(v) => v.truthy(),
            None => match option(it, o, "hourCycle")? {
                Some(v) => v.to_str().starts_with("h1") && v.to_str() != "h1" && matches!(&*v.to_str(), "h11" | "h12"),
                None => locale.starts_with("en") && !locale.ends_with("GB"),
            },
        };
        let shown = option(it, o, "timeZoneName")?.is_some();
        Ok(DateStyle { locale, utc: zone.eq_ignore_ascii_case("utc") || zone.eq_ignore_ascii_case("gmt"), twelve, parts, zone: shown })
    }

    fn text(&self, t: f64) -> String {
        let Some(p) = (if self.utc { date::parts(t) } else { date::local_parts(t) }) else { return "Invalid Date".into() };
        let two = |s: &str, v: i64| if s == "2-digit" { format!("{:02}", v % 100) } else { v.to_string() };
        let [w, y, m, d, h, mi, s] = &self.parts;
        let lang = self.locale.split(['-', '_']).next().unwrap_or("en");
        let words = matches!(&**m, "long" | "short" | "narrow");
        let name = |l: &[&str], i: i64, how: &str| {
            let n = l[i as usize];
            match how {
                "long" => n.to_string(),
                "narrow" => n[..1].to_string(),
                _ => n[..3].to_string(),
            }
        };
        let day = if words {
            let m = name(&MONTHS, p.month, m);
            let (dd, yy) = (two(d, p.day), two(y, p.year));
            match (self.locale == "en-US" || lang != "en", d.is_empty(), y.is_empty()) {
                (true, false, false) => format!("{m} {dd}, {yy}"),
                (true, false, true) => format!("{m} {dd}"),
                (false, false, false) => format!("{dd} {m} {yy}"),
                (false, false, true) => format!("{dd} {m}"),
                (_, true, false) => format!("{m} {yy}"),
                _ => m,
            }
        } else {
            let (mm, dd, yy) = (two(m, p.month + 1), two(d, p.day), two(y, p.year));
            let pad = |s: &str, v: &str| if s.is_empty() { String::new() } else { format!("{v:0>2}") };
            let (l, sep): ([String; 3], &str) = match (lang, &*self.locale) {
                ("en", "en-GB" | "en-AU" | "en-NZ" | "en-IE") | ("fr" | "es" | "it" | "pt" | "uz", _) => ([pad(d, &dd), pad(m, &mm), yy], "/"),
                ("en", "en-CA") | ("sv", _) => ([yy, pad(m, &mm), pad(d, &dd)], "-"),
                ("de" | "fi" | "cs" | "nb" | "no" | "da", _) => ([dd, mm, yy], "."),
                ("ru" | "uk" | "tr" | "pl" | "kk" | "ky", _) => ([pad(d, &dd), pad(m, &mm), yy], "."),
                ("ja" | "zh", _) => ([yy, mm, dd], "/"),
                _ => ([mm, dd, yy], "/"),
            };
            let on: Vec<(String, bool)> = l.into_iter().map(|s| (s, true)).collect();
            // Those that nobody asked for are left out.
            let order: Vec<&String> = match (lang, &*self.locale) {
                ("en", "en-CA") | ("sv" | "ja" | "zh", _) => vec![y, m, d],
                ("en", "en-GB" | "en-AU" | "en-NZ" | "en-IE") => vec![d, m, y],
                ("en", _) => vec![m, d, y],
                (l, _) if matches!(l, "fr" | "es" | "it" | "pt" | "uz" | "de" | "fi" | "cs" | "nb" | "no" | "da" | "ru" | "uk" | "tr" | "pl" | "kk" | "ky") => vec![d, m, y],
                _ => vec![m, d, y],
            };
            on.iter().zip(order).filter(|(_, o)| !o.is_empty()).map(|(s, _)| s.0.clone()).collect::<Vec<_>>().join(sep)
        };
        let day = match (w.is_empty(), day.is_empty()) {
            (true, _) => day,
            (_, true) => name(&DAYS, p.wday, w),
            _ => format!("{}, {day}", name(&DAYS, p.wday, w)),
        };
        let mut time = Vec::new();
        if !h.is_empty() {
            let v = if self.twelve { (p.hour + 11) % 12 + 1 } else { p.hour };
            time.push(if h == "2-digit" || !self.twelve { format!("{v:02}") } else { v.to_string() });
        }
        for (s, v) in [(mi, p.min), (s, p.sec)] {
            if !s.is_empty() {
                time.push(if time.is_empty() && s != "2-digit" { v.to_string() } else { format!("{v:02}") });
            }
        }
        let mut time = time.join(":");
        if !h.is_empty() && self.twelve {
            time.push_str(if p.hour < 12 { "\u{202F}AM" } else { "\u{202F}PM" });
        }
        if self.zone && !time.is_empty() {
            time.push_str(if self.utc { " UTC" } else { " GMT" });
        }
        match (day.is_empty(), time.is_empty()) {
            (false, false) => format!("{day}, {time}"),
            (false, true) => day,
            _ => time,
        }
    }
}

fn intl(it: &mut Interp) {
    let i = it.object();
    it.put_global("Intl", i.clone());
    let np = it.p.number.clone();
    it.method(&np, "toLocaleString", 0, |it, this, a| {
        let n = this_number(it, this)?;
        Ok(NumberStyle::new(it, &arg(a, 0), &arg(a, 1))?.text(n).into())
    });
    // Each kind of object has what it was made with in a function.
    let class = |it: &mut Interp, name: &str, f: fn(&mut Interp, &ObjRc, &[Value]) -> R<()>| {
        let p = it.object();
        let q = p.clone();
        let c = it.native(name, 0, move |it, _, a| {
            it.is_new();
            let o = make(Kind::Plain, "Object", Some(q.clone()));
            f(it, &o, a)?;
            Ok(o.into())
        });
        c.borrow_mut().props.put(key::PROTOTYPE, 0, p.clone().into());
        p.borrow_mut().props.put(key::CONSTRUCTOR, QUIET, c.clone().into());
        p.borrow_mut().props.put(TO_STRING_TAG, CHANGE, format!("Intl.{name}").into());
        it.method(&c, "supportedLocalesOf", 1, |it, _, a| {
            let l = if let Value::Str(_) = arg(a, 0) { vec![arg(a, 0)] } else { it.items(&arg(a, 0))? };
            Ok(it.array(l))
        });
        i.borrow_mut().props.put(Key::from(name), QUIET, c.into());
    };
    fn resolved(it: &mut Interp, o: &ObjRc, locale: &str, more: Vec<(&'static str, Value)>) {
        let locale = locale.to_string();
        it.method(o, "resolvedOptions", 0, move |it, _, _| {
            let l = [(Key::from("locale"), Value::from(&*locale))].into_iter().chain(more.iter().map(|(k, v)| (Key::from(*k), v.clone())));
            Ok(it.record(l))
        });
    }
    class(it, "NumberFormat", |it, o, a| {
        let s = Rc::new(NumberStyle::new(it, &arg(a, 0), &arg(a, 1))?);
        resolved(it, o, &s.locale, vec![("numberingSystem", "latn".into()), ("minimumFractionDigits", s.least.into()), ("maximumFractionDigits", s.most.into())]);
        let t = s.clone();
        it.method(o, "format", 1, move |it, _, a| {
            let n = it.numeric(&arg(a, 0))?;
            Ok(t.text(n.to_num()).into())
        });
        it.method(o, "formatToParts", 1, move |it, _, a| {
            let (sep, point) = marks(&s.locale);
            let t = s.text(it.to_number(&arg(a, 0))?);
            let mut l: Vec<(&str, String)> = Vec::new();
            let mut after = false;
            for c in t.chars() {
                let kind = match c {
                    c if c.is_ascii_digit() => if after { "fraction" } else { "integer" },
                    c if point.contains(c) => "decimal",
                    c if sep.contains(c) => "group",
                    '-' => "minusSign",
                    '%' => "percentSign",
                    _ => if s.style == "currency" { "currency" } else { "literal" },
                };
                after |= kind == "decimal";
                match l.last_mut() {
                    Some((k, s)) if *k == kind => s.push(c),
                    _ => l.push((kind, c.to_string())),
                }
            }
            let l = l.into_iter().map(|(k, s)| it.record([(Key::from("type"), k.into()), (key::VALUE, s.into())])).collect();
            Ok(it.array(l))
        });
        Ok(())
    });
    class(it, "DateTimeFormat", |it, o, a| {
        let s = DateStyle::new(it, &arg(a, 0), &arg(a, 1), true, false)?;
        let zone = if s.utc { "UTC".to_string() } else { zone_name() };
        resolved(it, o, &s.locale, vec![("calendar", "gregory".into()), ("numberingSystem", "latn".into()), ("timeZone", zone.into())]);
        it.method(o, "format", 1, move |it, _, a| {
            let t = match arg(a, 0) {
                Value::Undef => it.now(),
                v => it.to_number(&v)?,
            };
            if t.is_nan() {
                return Err(it.error("RangeError", "Invalid time value"));
            }
            Ok(s.text(t).into())
        });
        Ok(())
    });
    class(it, "Collator", |it, o, a| {
        let l = locale_of(it, &arg(a, 0))?;
        let numeric = option(it, &arg(a, 1), "numeric")?.is_some_and(|v| v.truthy());
        resolved(it, o, &l, vec![("usage", "sort".into()), ("sensitivity", "variant".into()), ("numeric", numeric.into())]);
        it.method(o, "compare", 2, move |it, _, a| {
            let (x, y) = (it.to_text(&arg(a, 0))?, it.to_text(&arg(a, 1))?);
            if numeric {
                let (m, n) = (text_number(&x), text_number(&y));
                if let Some(o) = m.partial_cmp(&n).filter(|o| *o as i32 != 0) {
                    return Ok((o as i32 as f64).into());
                }
            }
            Ok((collate(&x, &y) as i32 as f64).into())
        });
        Ok(())
    });
    class(it, "PluralRules", |it, o, a| {
        let l = locale_of(it, &arg(a, 0))?;
        let ordinal = option(it, &arg(a, 1), "type")?.is_some_and(|v| v.to_str() == "ordinal");
        resolved(it, o, &l, vec![("type", if ordinal { "ordinal" } else { "cardinal" }.into())]);
        it.method(o, "select", 1, move |it, _, a| {
            let n = it.to_number(&arg(a, 0))?;
            Ok(if ordinal {
                match (n % 10.0, n % 100.0) {
                    (1.0, h) if h != 11.0 => "one",
                    (2.0, h) if h != 12.0 => "two",
                    (3.0, h) if h != 13.0 => "few",
                    _ => "other",
                }
            } else if n == 1.0 {
                "one"
            } else {
                "other"
            }
            .into())
        });
        Ok(())
    });
    class(it, "ListFormat", |it, o, a| {
        let l = locale_of(it, &arg(a, 0))?;
        let word = if option(it, &arg(a, 1), "type")?.is_some_and(|v| v.to_str() == "disjunction") { "or" } else { "and" };
        resolved(it, o, &l, Vec::new());
        it.method(o, "format", 1, move |it, _, a| {
            let l = it.list(&arg(a, 0))?.iter().map(Value::to_str).collect::<Vec<_>>();
            Ok(match &l[..] {
                [] => String::new(),
                [a] => a.clone(),
                [a, b] => format!("{a} {word} {b}"),
                [l @ .., z] => format!("{}, {word} {z}", l.join(", ")),
            }
            .into())
        });
        Ok(())
    });
}

/// The name of the zone of this computer.
fn zone_name() -> String {
    std::fs::read_link("/etc/localtime").ok().and_then(|p| p.to_str().and_then(|s| s.split_once("zoneinfo/")).map(|x| x.1.to_string())).unwrap_or("UTC".into())
}
