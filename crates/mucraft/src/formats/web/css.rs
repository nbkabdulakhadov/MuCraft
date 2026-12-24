//! Style sheets: rules, selectors (level 4, nesting too), `@media` for
//! paper, `@supports`, `@layer`, `@page` and `@font-face`, and values as
//! tokens.

use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unit {
    Px,
    Em,
    Rem,
    Ex,
    Ch,
    Lh,
    Vw,
    Vh,
    Vmin,
    Vmax,
    Fr,
    /// Angles, in degrees.
    Deg,
    Other,
}

/// A piece of a value. Lengths in absolute units are in pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(Rc<str>),
    Hash(Rc<str>),
    Str(Rc<str>),
    Url(Rc<str>),
    Num(f32),
    Pct(f32),
    Dim(f32, Unit),
    Func(Rc<str>, Vec<Tok>),
    Comma,
    Slash,
    Delim(char),
}

impl Tok {
    pub fn ident(&self) -> Option<&str> {
        if let Tok::Ident(s) = self { Some(s) } else { None }
    }

    pub fn is(&self, name: &str) -> bool {
        self.ident() == Some(name)
    }
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || c as u32 >= 0x80
}

/// The escape after a backslash; moves past it.
fn escape(c: &[char], p: &mut usize) -> char {
    let mut v = 0u32;
    let mut n = 0;
    while n < 6 && c.get(*p).is_some_and(|c| c.is_ascii_hexdigit()) {
        v = v * 16 + c[*p].to_digit(16).unwrap();
        *p += 1;
        n += 1;
    }
    if n > 0 {
        if c.get(*p).is_some_and(|c| c.is_whitespace()) {
            *p += 1;
        }
        return char::from_u32(v).filter(|c| *c != '\0').unwrap_or('\u{FFFD}');
    }
    let ch = c.get(*p).copied();
    *p += ch.is_some() as usize;
    ch.unwrap_or('\u{FFFD}')
}

/// Whether [`name`] takes what is here: a letter, or a backslash that does
/// not end the line.
fn in_name(c: &[char], p: usize) -> bool {
    c.get(p).is_some_and(|ch| is_name(*ch) || *ch == '\\' && c.get(p + 1) != Some(&'\n'))
}

fn name(c: &[char], p: &mut usize) -> String {
    let mut s = String::new();
    while in_name(c, *p) {
        *p += 1;
        s.push(if c[*p - 1] == '\\' { escape(c, p) } else { c[*p - 1] });
    }
    s
}

fn string(c: &[char], p: &mut usize) -> String {
    let q = c[*p];
    *p += 1;
    let mut s = String::new();
    while let Some(&ch) = c.get(*p) {
        *p += 1;
        match ch {
            '\\' => match c.get(*p) {
                Some('\n') => *p += 1,
                Some(_) => s.push(escape(c, p)),
                None => {}
            },
            _ if ch == q => break,
            _ => s.push(ch),
        }
    }
    s
}

fn number(c: &[char], p: usize) -> Option<(f32, usize)> {
    let mut q = p;
    if matches!(c.get(q), Some('+' | '-')) {
        q += 1;
    }
    let digits = |q: &mut usize| {
        let s = *q;
        while c.get(*q).is_some_and(|c| c.is_ascii_digit()) {
            *q += 1;
        }
        *q > s
    };
    let a = digits(&mut q);
    let mut b = false;
    if c.get(q) == Some(&'.') && c.get(q + 1).is_some_and(|c| c.is_ascii_digit()) {
        q += 1;
        b = digits(&mut q);
    }
    if !a && !b {
        return None;
    }
    if matches!(c.get(q), Some('e' | 'E')) {
        let mut r = q + 1;
        if matches!(c.get(r), Some('+' | '-')) {
            r += 1;
        }
        if digits(&mut r) {
            q = r;
        }
    }
    c[p..q].iter().collect::<String>().parse().ok().map(|v: f32| (v, q))
}

fn dimension(v: f32, unit: &str) -> Tok {
    let (f, u) = match &unit.to_ascii_lowercase()[..] {
        "px" => (1.0, Unit::Px),
        "pt" => (4.0 / 3.0, Unit::Px),
        "pc" => (16.0, Unit::Px),
        "in" => (96.0, Unit::Px),
        "cm" => (96.0 / 2.54, Unit::Px),
        "mm" => (96.0 / 25.4, Unit::Px),
        "q" => (96.0 / 101.6, Unit::Px),
        "em" => (1.0, Unit::Em),
        "rem" => (1.0, Unit::Rem),
        "ex" => (1.0, Unit::Ex),
        "ch" | "ic" => (1.0, Unit::Ch),
        "lh" | "rlh" => (1.0, Unit::Lh),
        "vw" | "svw" | "lvw" | "dvw" | "vi" | "cqw" | "cqi" => (1.0, Unit::Vw),
        "vh" | "svh" | "lvh" | "dvh" | "vb" | "cqh" | "cqb" => (1.0, Unit::Vh),
        "vmin" | "cqmin" => (1.0, Unit::Vmin),
        "vmax" | "cqmax" => (1.0, Unit::Vmax),
        "fr" => (1.0, Unit::Fr),
        "deg" => (1.0, Unit::Deg),
        "grad" => (0.9, Unit::Deg),
        "rad" => (180.0 / std::f32::consts::PI, Unit::Deg),
        "turn" => (360.0, Unit::Deg),
        _ => (1.0, Unit::Other),
    };
    Tok::Dim(v * f, u)
}

/// Cuts a value into tokens; those within brackets into their function.
pub fn tokens(s: &str) -> Vec<Tok> {
    let c: Vec<char> = s.chars().collect();
    let mut p = 0;
    list(&c, &mut p, None, 0)
}

fn list(c: &[char], p: &mut usize, close: Option<char>, depth: u32) -> Vec<Tok> {
    let mut v = Vec::new();
    while let Some(&ch) = c.get(*p) {
        if Some(ch) == close {
            *p += 1;
            break;
        }
        if ch.is_whitespace() {
            *p += 1;
            continue;
        }
        if ch == '/' && c.get(*p + 1) == Some(&'*') {
            *p += 2;
            while *p < c.len() && !(c[*p] == '*' && c.get(*p + 1) == Some(&'/')) {
                *p += 1;
            }
            *p = (*p + 2).min(c.len());
            continue;
        }
        if let Some((n, q)) = number(c, *p).filter(|_| ch != '-' && ch != '+' || c.get(*p + 1).is_some_and(|c| c.is_ascii_digit() || *c == '.')) {
            *p = q;
            if c.get(q) == Some(&'%') {
                *p += 1;
                v.push(Tok::Pct(n / 100.0));
            } else if c.get(q).is_some_and(|c| is_name(*c) && *c != '-' || *c == '\\') {
                let u = name(c, p);
                v.push(dimension(n, &u));
            } else {
                v.push(Tok::Num(n));
            }
            continue;
        }
        if in_name(c, *p) {
            // A minus by itself is an operator.
            if ch == '-' && !c.get(*p + 1).is_some_and(|c| is_name(*c) || *c == '\\') {
                *p += 1;
                v.push(Tok::Delim('-'));
                continue;
            }
            let n = name(c, p);
            if c.get(*p) != Some(&'(') {
                // Names that mean something do so in any case.
                v.push(Tok::Ident(if n.is_ascii() && !n.starts_with("--") { n.to_ascii_lowercase().into() } else { n.into() }));
                continue;
            }
            *p += 1;
            let n = n.to_ascii_lowercase();
            if n == "url" {
                let mut q = *p;
                while c.get(q).is_some_and(|c| c.is_whitespace()) {
                    q += 1;
                }
                if !matches!(c.get(q), Some('"' | '\'')) {
                    let mut s = String::new();
                    while let Some(&ch) = c.get(q) {
                        q += 1;
                        match ch {
                            ')' => break,
                            '\\' => s.push(escape(c, &mut q)),
                            _ => s.push(ch),
                        }
                    }
                    *p = q;
                    v.push(Tok::Url(s.trim().into()));
                    continue;
                }
            }
            let inner = if depth < 64 { list(c, p, Some(')'), depth + 1) } else { Vec::new() };
            if n == "url" {
                if let Some(Tok::Str(s)) = inner.first() {
                    v.push(Tok::Url(s.clone()));
                }
                continue;
            }
            v.push(Tok::Func(n.into(), inner));
            continue;
        }
        match ch {
            '"' | '\'' => v.push(Tok::Str(string(c, p).into())),
            '#' => {
                *p += 1;
                v.push(Tok::Hash(name(c, p).into()));
            }
            ',' => {
                *p += 1;
                v.push(Tok::Comma);
            }
            '/' => {
                *p += 1;
                v.push(Tok::Slash);
            }
            '(' | '[' | '{' => {
                *p += 1;
                let (n, e) = match ch {
                    '(' => ("", ')'),
                    '[' => ("[", ']'),
                    _ => ("{", '}'),
                };
                let inner = if depth < 64 { list(c, p, Some(e), depth + 1) } else { Vec::new() };
                v.push(Tok::Func(n.into(), inner));
            }
            _ => {
                *p += 1;
                v.push(Tok::Delim(ch));
            }
        }
    }
    v
}

/// The parts of a list between its commas.
pub fn split(t: &[Tok]) -> impl Iterator<Item = &[Tok]> {
    t.split(|t| *t == Tok::Comma)
}

#[derive(Clone, Debug)]
pub struct Decl {
    pub name: Rc<str>,
    pub value: Rc<[Tok]>,
    pub important: bool,
    /// It has `var()` in it, to be put in first.
    pub vars: bool,
}

fn has_vars(t: &[Tok]) -> bool {
    t.iter().any(|t| matches!(t, Tok::Func(n, a) if &**n == "var" || &**n == "env" || has_vars(a)))
}

fn declaration(s: &str) -> Option<Decl> {
    let (n, v) = s.split_once(':')?;
    let n = n.trim();
    if n.is_empty() || n.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let n = if n.starts_with("--") { n.to_string() } else { n.to_ascii_lowercase() };
    // Names with a prefix of browsers mean the same.
    let n = match n.strip_prefix("-webkit-").or(n.strip_prefix("-moz-")) {
        Some(r) if !matches!(r, "box-orient" | "line-clamp" | "appearance" | "text-fill-color" | "text-stroke" | "margin-start") => r.to_string(),
        _ => n,
    };
    // Its ranges look like numbers and signs, but are not.
    let mut value = if n == "unicode-range" { vec![Tok::Str(v.trim().into())] } else { tokens(v) };
    let mut important = false;
    if let [.., Tok::Delim('!'), Tok::Ident(i)] = &value[..] {
        if &**i == "important" {
            important = true;
            value.truncate(value.len() - 2);
        }
    }
    if value.is_empty() && !n.starts_with("--") {
        return None;
    }
    Some(Decl { name: n.into(), vars: has_vars(&value), value: value.into(), important })
}

/// The declarations of a `style` attribute.
pub fn declarations(s: &str) -> Vec<Decl> {
    let c: Vec<char> = s.chars().collect();
    let mut sheet = Sheet::default();
    let mut p = 0;
    let (d, _) = body(&c, &mut p, &mut sheet, None, &Media::default(), 0);
    d
}

// ---------------------------------------------------------------------------
// Selectors

#[derive(Clone, Debug, PartialEq)]
pub enum Simple {
    Any,
    Tag(Rc<str>),
    Id(Rc<str>),
    Class(Rc<str>),
    /// Name, operator, value, and whether case does not matter.
    Attr(Rc<str>, char, Rc<str>, bool),
    Root,
    Empty,
    /// The n-th (an+b) of its siblings, from the end, of its kind only, or
    /// of those that match.
    Nth { a: i32, b: i32, last: bool, of_type: bool, of: Option<Rc<[Selector]>> },
    Only { of_type: bool },
    Link,
    Checked,
    Enabled(bool),
    Lang(Vec<Rc<str>>),
    Dir(bool),
    Is(Rc<[Selector]>),
    /// Like `Is`, but it does not count.
    Where(Rc<[Selector]>),
    Not(Rc<[Selector]>),
    Has(Vec<(Comb, Selector)>),
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Comb {
    Descendant,
    Child,
    Next,
    Later,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Selector {
    /// From the right: what an element must be, and how the one before it
    /// is related.
    pub parts: Vec<(Vec<Simple>, Option<Comb>)>,
    pub pseudo: Option<Rc<str>>,
    pub weight: (u32, u32, u32),
}

fn weight_of(list: &[Selector]) -> (u32, u32, u32) {
    list.iter().map(|s| s.weight).max().unwrap_or_default()
}

/// A list of selectors; those that are not understood are left out.
pub fn selectors(s: &str) -> Vec<Selector> {
    parts(s, ',').into_iter().filter_map(|p| selector(p.trim())).collect()
}

/// Cuts text at a character that is not in brackets or quotes.
pub fn parts(s: &str, at: char) -> Vec<&str> {
    let (mut depth, mut quote, mut start) = (0i32, None, 0);
    let mut v = Vec::new();
    let mut skip = false;
    for (i, c) in s.char_indices() {
        if std::mem::take(&mut skip) {
            continue;
        }
        match c {
            '\\' => skip = true,
            _ if quote == Some(c) => quote = None,
            _ if quote.is_some() => {}
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ if c == at && depth <= 0 => {
                v.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    v.push(&s[start..]);
    v
}

fn nth(s: &str) -> Option<(i32, i32)> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match &t[..] {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let Some(i) = t.find('n') else { return Some((0, t.parse().ok()?)) };
    let a = match &t[..i] {
        "" | "+" => 1,
        "-" => -1,
        x => x.parse().ok()?,
    };
    Some((a, if i + 1 < t.len() { t[i + 1..].parse().ok()? } else { 0 }))
}

fn selector(s: &str) -> Option<Selector> {
    let c: Vec<char> = s.chars().collect();
    let mut p = 0;
    let mut out = Selector::default();
    let mut list: Vec<(Vec<Simple>, Option<Comb>)> = Vec::new();
    let mut now: Vec<Simple> = Vec::new();
    let mut comb = None;
    while p < c.len() {
        let ch = c[p];
        if ch.is_whitespace() || matches!(ch, '>' | '+' | '~') {
            let mut k = Comb::Descendant;
            while p < c.len() && (c[p].is_whitespace() || matches!(c[p], '>' | '+' | '~')) {
                match c[p] {
                    '>' => k = Comb::Child,
                    '+' => k = Comb::Next,
                    '~' => k = Comb::Later,
                    _ => {}
                }
                p += 1;
            }
            if p >= c.len() {
                break;
            }
            if now.is_empty() {
                return None;
            }
            list.push((std::mem::take(&mut now), comb));
            comb = Some(k);
            continue;
        }
        match ch {
            '*' => {
                p += 1;
                if c.get(p) == Some(&'|') {
                    p += 1;
                    continue;
                }
                now.push(Simple::Any);
            }
            '|' => p += 1,
            '#' => {
                p += 1;
                now.push(Simple::Id(name(&c, &mut p).into()));
                out.weight.0 += 1;
            }
            '.' => {
                p += 1;
                let n = name(&c, &mut p);
                if n.is_empty() {
                    return None;
                }
                now.push(Simple::Class(n.into()));
                out.weight.1 += 1;
            }
            '[' => {
                p += 1;
                let skip = |p: &mut usize| while c.get(*p).is_some_and(|c| c.is_whitespace()) { *p += 1 };
                skip(&mut p);
                let mut n = name(&c, &mut p).to_ascii_lowercase();
                if c.get(p) == Some(&'|') && c.get(p + 1) != Some(&'=') {
                    p += 1;
                    n = name(&c, &mut p).to_ascii_lowercase();
                }
                skip(&mut p);
                let op = *c.get(p)?;
                p += 1;
                let (mut value, mut plain) = (String::new(), false);
                if op != ']' {
                    if op != '=' {
                        if c.get(p) != Some(&'=') {
                            return None;
                        }
                        p += 1;
                    }
                    skip(&mut p);
                    value = if matches!(c.get(p)?, '"' | '\'') { string(&c, &mut p) } else { name(&c, &mut p) };
                    skip(&mut p);
                    if matches!(c.get(p), Some('i' | 'I' | 's' | 'S')) {
                        plain = matches!(c[p], 'i' | 'I');
                        p += 1;
                        skip(&mut p);
                    }
                    if c.get(p) != Some(&']') {
                        return None;
                    }
                    p += 1;
                }
                now.push(Simple::Attr(n.into(), op, value.into(), plain));
                out.weight.1 += 1;
            }
            ':' => {
                p += 1;
                let element = c.get(p) == Some(&':');
                if element {
                    p += 1;
                }
                let n = name(&c, &mut p).to_ascii_lowercase();
                let mut arg = None;
                if c.get(p) == Some(&'(') {
                    let start = p + 1;
                    let mut depth = 0;
                    while p < c.len() {
                        match c[p] {
                            '(' => depth += 1,
                            ')' => depth -= 1,
                            _ => {}
                        }
                        p += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    arg = Some(c[start..p.saturating_sub(1).max(start)].iter().collect::<String>());
                }
                if element || arg.is_none() && matches!(&n[..], "before" | "after" | "first-line" | "first-letter") {
                    let n = if n == "-webkit-details-marker" { "marker".into() } else { n };
                    out.pseudo = Some(n.into());
                    out.weight.2 += 1;
                    continue;
                }
                let sel = pseudo(&n, arg.as_deref());
                out.weight = match &sel {
                    Simple::Where(_) => out.weight,
                    Simple::Is(l) | Simple::Not(l) => add(out.weight, weight_of(l)),
                    Simple::Has(l) => add(out.weight, l.iter().map(|s| s.1.weight).max().unwrap_or_default()),
                    Simple::Nth { of: Some(l), .. } => add(add(out.weight, (0, 1, 0)), weight_of(l)),
                    _ => add(out.weight, (0, 1, 0)),
                };
                now.push(sel);
            }
            _ if in_name(&c, p) => {
                let n = name(&c, &mut p);
                if c.get(p) == Some(&'|') {
                    p += 1;
                    continue;
                }
                now.push(Simple::Tag(n.to_ascii_lowercase().into()));
                out.weight.2 += 1;
            }
            _ => return None,
        }
    }
    if now.is_empty() && out.pseudo.is_none() {
        return None;
    }
    if now.is_empty() {
        now.push(Simple::Any);
    }
    list.push((now, comb));
    // Each part says how the one to its left is related to it.
    list.reverse();
    out.parts = list;
    Some(out)
}

fn add(a: (u32, u32, u32), b: (u32, u32, u32)) -> (u32, u32, u32) {
    (a.0 + b.0, a.1 + b.1, a.2 + b.2)
}

fn pseudo(n: &str, arg: Option<&str>) -> Simple {
    let count = |last, of_type| {
        let a = arg.unwrap_or("");
        let (f, of) = match a.split_once(" of ") {
            Some((f, of)) => (f, Some(selectors(of).into())),
            None => (a, None),
        };
        nth(f).map_or(Simple::Never, |(a, b)| Simple::Nth { a, b, last, of_type, of })
    };
    let first = |last, of_type| Simple::Nth { a: 0, b: 1, last, of_type, of: None };
    match (n, arg) {
        ("root" | "scope" | "host", None) => Simple::Root,
        ("empty", None) => Simple::Empty,
        ("first-child", None) => first(false, false),
        ("last-child", None) => first(true, false),
        ("first-of-type", None) => first(false, true),
        ("last-of-type", None) => first(true, true),
        ("only-child", None) => Simple::Only { of_type: false },
        ("only-of-type", None) => Simple::Only { of_type: true },
        ("nth-child", Some(_)) => count(false, false),
        ("nth-last-child", Some(_)) => count(true, false),
        ("nth-of-type", Some(_)) => count(false, true),
        ("nth-last-of-type", Some(_)) => count(true, true),
        ("link" | "any-link", None) => Simple::Link,
        ("checked", None) => Simple::Checked,
        ("enabled", None) => Simple::Enabled(true),
        ("disabled", None) => Simple::Enabled(false),
        ("defined" | "read-write", None) => Simple::Any,
        ("lang", Some(a)) => Simple::Lang(a.split(',').map(|l| l.trim().trim_matches(['"', '\'']).to_ascii_lowercase().into()).collect()),
        ("dir", Some(a)) => Simple::Dir(a.trim() == "rtl"),
        ("is" | "matches" | "any" | "-webkit-any" | "-moz-any", Some(a)) => Simple::Is(selectors(a).into()),
        ("where", Some(a)) => Simple::Where(selectors(a).into()),
        ("not", Some(a)) => Simple::Not(selectors(a).into()),
        ("has", Some(a)) => Simple::Has(
            parts(a, ',')
                .into_iter()
                .filter_map(|s| {
                    let s = s.trim();
                    let (k, s) = match s.chars().next()? {
                        '>' => (Comb::Child, &s[1..]),
                        '+' => (Comb::Next, &s[1..]),
                        '~' => (Comb::Later, &s[1..]),
                        _ => (Comb::Descendant, s),
                    };
                    Some((k, selector(s.trim())?))
                })
                .collect(),
        ),
        _ => Simple::Never,
    }
}

// ---------------------------------------------------------------------------
// Rules

/// What `@media` is asked about: the size of the page in pixels.
#[derive(Clone, Debug)]
pub struct Media {
    pub width: f32,
    pub height: f32,
    /// For paper, rather than for a reader's screen.
    pub print: bool,
    /// Features with values that somebody asked for.
    pub features: Rc<Vec<(String, String)>>,
}

impl Default for Media {
    fn default() -> Media {
        Media { width: 718.0, height: 1047.0, print: true, features: Rc::default() }
    }
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub sel: Selector,
    /// The layer: those without one (the greatest number) win.
    pub layer: u32,
    pub order: u32,
    pub decls: Rc<[Decl]>,
}

#[derive(Clone, Debug, Default)]
pub struct PageRule {
    /// Its name, and whether it is for the first, left, right or blank ones.
    pub name: String,
    pub pseudo: String,
    /// Its layer, as for other rules.
    pub layer: u32,
    pub decls: Vec<Decl>,
    /// The boxes in the margins, like `top-center`.
    pub boxes: Vec<(String, Vec<Decl>)>,
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub rules: Vec<Rule>,
    pub faces: Vec<Vec<Decl>>,
    pub pages: Vec<PageRule>,
    /// What the animations start and end with.
    pub frames: HashMap<String, [Rc<[Decl]>; 2]>,
    pub counters: HashMap<String, Vec<Decl>>,
    layers: Vec<String>,
    /// Bytes of the selectors of rules within rules.
    nested: usize,
}

/// The most bytes of the selectors of all rules within rules: each holds
/// those around it, as often as it names them.
const MOST_NESTED: usize = 4 << 20;

/// Reads another sheet: its address and contents.
pub type Import<'a> = &'a dyn Fn(&str) -> Option<String>;

impl Sheet {
    /// Adds the rules of a sheet, with those that it imports.
    pub fn add(&mut self, text: &str, media: &Media, import: Import) {
        self.add_in(text, media, import, "", 0);
    }

    fn add_in(&mut self, text: &str, media: &Media, import: Import, layer: &str, depth: u32) {
        let c: Vec<char> = text.chars().collect();
        let mut p = 0;
        // A brace too many does not end the sheet.
        while p < c.len() {
            crate::util::stop::check();
            self.block(&c, &mut p, media, Some(import), None, layer, depth);
        }
    }

    fn layer(&mut self, name: &str) -> u32 {
        if name.is_empty() {
            return u32::MAX;
        }
        match self.layers.iter().position(|l| l == name) {
            Some(i) => i as u32,
            None => {
                self.layers.push(name.into());
                self.layers.len() as u32 - 1
            }
        }
    }

    fn rule(&mut self, sel: &str, decls: Vec<Decl>, layer: &str) {
        self.nested += if sel.contains(":is(") { sel.len() } else { 0 };
        if decls.is_empty() || self.nested > MOST_NESTED {
            return;
        }
        let sel = selectors(sel);
        let layer = self.layer(layer);
        let decls: Rc<[Decl]> = decls.into();
        for s in sel {
            let order = self.rules.len() as u32;
            self.rules.push(Rule { sel: s.clone(), layer, order, decls: decls.clone() });
        }
    }

    /// Rules up to the end of a block.
    #[allow(clippy::too_many_arguments)]
    fn block(&mut self, c: &[char], p: &mut usize, media: &Media, import: Option<Import>, parent: Option<&str>, layer: &str, depth: u32) {
        while let Some((head, open)) = prelude(c, p) {
            let head = head.trim();
            let Some(rule) = head.strip_prefix('@') else {
                if !open {
                    continue;
                }
                let sel = nest(head, parent);
                let (d, _) = body(c, p, self, Some((&sel, layer)), media, depth + 1);
                self.rule(&sel, d, layer);
                continue;
            };
            let n = rule.find(|c: char| !is_name(c)).unwrap_or(rule.len());
            let (kind, rest) = (rule[..n].to_ascii_lowercase(), rule[n..].trim());
            let kind = kind.trim_start_matches("-webkit-").trim_start_matches("-moz-").to_string();
            if !open {
                match &kind[..] {
                    "import" => {
                        if let (Some(import), true) = (import, depth < 8) {
                            let t = tokens(rest);
                            let url = match t.first() {
                                Some(Tok::Str(u) | Tok::Url(u)) => u.clone(),
                                _ => continue,
                            };
                            let mut sub = layer.to_string();
                            let mut q = rest;
                            q = q.strip_prefix("url(").and_then(|r| r.split_once(')')).map_or_else(|| q.get(url.len() + 2..).unwrap_or(""), |r| r.1).trim();
                            if let Some(r) = q.strip_prefix("layer") {
                                let name = r.strip_prefix('(').and_then(|r| r.split_once(')'));
                                sub = join(layer, name.map_or("(anonymous)", |n| n.0));
                                self.layer(&sub);
                                q = name.map_or(r, |n| n.1).trim();
                            }
                            if let Some(r) = q.strip_prefix("supports(") {
                                q = r.split_once(')').map_or("", |r| r.1).trim();
                            }
                            if q.is_empty() || applies(q, media) {
                                if let Some(text) = import(&url) {
                                    self.add_in(&text, media, import, &sub, depth + 1);
                                }
                            }
                        }
                    }
                    "layer" => parts(rest, ',').into_iter().for_each(|l| {
                        self.layer(&join(layer, l.trim()));
                    }),
                    _ => {}
                }
                continue;
            }
            let on = match &kind[..] {
                "media" => applies(rest, media),
                "supports" => supports(rest),
                "container" => applies(rest.find('(').map_or("", |i| &rest[i..]), &Media { print: true, ..media.clone() }),
                "document" | "scope" | "starting-style" => kind == "scope",
                "layer" => {
                    let l = join(layer, if rest.is_empty() { "(anonymous)" } else { rest });
                    self.layer(&l);
                    self.block(c, p, media, None, parent, &l, depth + 1);
                    continue;
                }
                "font-face" => {
                    let (d, _) = body(c, p, self, None, media, depth + 1);
                    self.faces.push(d);
                    continue;
                }
                "page" => {
                    let (decls, boxes) = body(c, p, self, None, media, depth + 1);
                    let layer = self.layer(layer);
                    for one in rest.split(',') {
                        let (name, pseudo) = one.split_once(':').unwrap_or((one, ""));
                        self.pages.push(PageRule { name: name.trim().into(), pseudo: pseudo.trim().to_ascii_lowercase(), layer, decls: decls.clone(), boxes: boxes.clone() });
                    }
                    continue;
                }
                "counter-style" => {
                    let (d, _) = body(c, p, self, None, media, depth + 1);
                    self.counters.insert(rest.into(), d);
                    continue;
                }
                "keyframes" => {
                    let mut ends: [Rc<[Decl]>; 2] = [Rc::new([]), Rc::new([])];
                    while let Some((h, true)) = prelude(c, p) {
                        let mut none = Sheet::default();
                        let (d, _) = body(c, p, &mut none, None, media, depth + 1);
                        let d: Rc<[Decl]> = d.into();
                        for h in h.split(',') {
                            match h.trim() {
                                "from" | "0%" => ends[0] = d.clone(),
                                "to" | "100%" => ends[1] = d.clone(),
                                _ => {}
                            }
                        }
                    }
                    self.frames.insert(rest.trim_matches(['"', '\'']).into(), ends);
                    continue;
                }
                _ => false,
            };
            if on && depth < 32 {
                self.block(c, p, media, import, parent, layer, depth + 1);
            } else {
                skip(c, p);
            }
        }
    }
}

fn join(layer: &str, name: &str) -> String {
    if layer.is_empty() { name.into() } else { format!("{layer}.{name}") }
}

/// A selector within the rule of another one; one that would get very long
/// matches nothing.
fn nest(s: &str, parent: Option<&str>) -> String {
    let Some(up) = parent else { return s.into() };
    if s.bytes().filter(|b| matches!(b, b'&' | b',')).count().saturating_add(1) * (up.len() + 6) > 1 << 16 {
        return ":is()".into();
    }
    parts(s, ',')
        .into_iter()
        .map(|s| {
            let s = s.trim();
            if s.contains('&') {
                s.replace('&', &format!(":is({up})"))
            } else {
                format!(":is({up}) {s}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Text up to a `{` (true) or `;`; `None` at the end of the block.
fn prelude(c: &[char], p: &mut usize) -> Option<(String, bool)> {
    let mut s = String::new();
    let mut depth = 0i32;
    while let Some(&ch) = c.get(*p) {
        match ch {
            '/' if c.get(*p + 1) == Some(&'*') => {
                *p += 2;
                while *p < c.len() && !(c[*p] == '*' && c.get(*p + 1) == Some(&'/')) {
                    *p += 1;
                }
                *p = (*p + 2).min(c.len());
                continue;
            }
            '<' if c[*p..].starts_with(&['<', '!', '-', '-']) && s.trim().is_empty() => {
                *p += 4;
                continue;
            }
            '-' if c[*p..].starts_with(&['-', '-', '>']) && s.trim().is_empty() => {
                *p += 3;
                continue;
            }
            '"' | '\'' => {
                let start = *p;
                string(c, p);
                s.extend(&c[start..*p]);
                continue;
            }
            '\\' => {
                s.push(ch);
                *p += 1;
                if let Some(&n) = c.get(*p) {
                    s.push(n);
                    *p += 1;
                }
                continue;
            }
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '{' if depth <= 0 => {
                *p += 1;
                return Some((s, true));
            }
            ';' if depth <= 0 => {
                *p += 1;
                if s.trim().is_empty() {
                    s.clear();
                    continue;
                }
                return Some((s, false));
            }
            '}' => {
                *p += 1;
                return None;
            }
            _ => {}
        }
        s.push(ch);
        *p += 1;
    }
    None
}

/// Passes the rest of a block.
fn skip(c: &[char], p: &mut usize) {
    let mut depth = 1;
    while let Some(&ch) = c.get(*p) {
        match ch {
            '"' | '\'' => {
                string(c, p);
                continue;
            }
            '/' if c.get(*p + 1) == Some(&'*') => {
                *p += 2;
                while *p < c.len() && !(c[*p] == '*' && c.get(*p + 1) == Some(&'/')) {
                    *p += 1;
                }
                *p += 1;
            }
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        *p += 1;
        if depth == 0 {
            break;
        }
    }
    // A comment may have no end.
    *p = (*p).min(c.len());
}

type Body = (Vec<Decl>, Vec<(String, Vec<Decl>)>);

/// The declarations of a block; rules within it go to the sheet, and those
/// of the margins of a page to a list.
fn body(c: &[char], p: &mut usize, sheet: &mut Sheet, rule: Option<(&str, &str)>, media: &Media, depth: u32) -> Body {
    let mut decls = Vec::new();
    let mut boxes = Vec::new();
    loop {
        let before = *p;
        // The last declaration needs no end.
        let mut text = String::new();
        let found = prelude_or_rest(c, p, &mut text);
        match found {
            End::Declaration | End::Last => {
                decls.extend(declaration(&text));
                if found == End::Last {
                    break;
                }
            }
            End::Open => {
                let head = text.trim().to_string();
                // A value may have braces of its own.
                if head.starts_with("--") && head.contains(':') {
                    skip(c, p);
                    continue;
                }
                if depth > 32 {
                    skip(c, p);
                    continue;
                }
                match (rule, head.strip_prefix('@')) {
                    (Some((sel, layer)), None) => {
                        let nested = nest(&head, Some(sel));
                        let (d, _) = body(c, p, sheet, Some((&nested, layer)), media, depth + 1);
                        sheet.rule(&nested, d, layer);
                    }
                    (Some((sel, layer)), Some(_)) => {
                        // Conditions within a rule: what is in them is of
                        // the rule.
                        let on = if let Some(q) = head.strip_prefix("@media") {
                            applies(q.trim(), media)
                        } else if let Some(q) = head.strip_prefix("@supports") {
                            supports(q.trim())
                        } else {
                            head.starts_with("@layer")
                        };
                        if on {
                            let (d, _) = body(c, p, sheet, Some((sel, layer)), media, depth + 1);
                            sheet.rule(sel, d, layer);
                        } else {
                            skip(c, p);
                        }
                    }
                    (None, Some(name)) => {
                        let (d, _) = body(c, p, sheet, None, media, depth + 1);
                        boxes.push((name.trim().to_ascii_lowercase(), d));
                    }
                    (None, None) => skip(c, p),
                }
            }
        }
        if *p == before {
            break;
        }
    }
    (decls, boxes)
}

#[derive(PartialEq, Clone, Copy)]
enum End {
    Declaration,
    Open,
    Last,
}

fn prelude_or_rest(c: &[char], p: &mut usize, out: &mut String) -> End {
    let start = *p;
    match prelude(c, p) {
        Some((s, open)) => {
            *out = s;
            if open { End::Open } else { End::Declaration }
        }
        None => {
            // Again, for the text up to the end.
            let end = if *p > start && c.get(*p - 1) == Some(&'}') { *p - 1 } else { *p };
            let mut q = start;
            let mut rest: Vec<char> = c[start..end].to_vec();
            rest.push(';');
            let _ = &mut q;
            let mut r = 0;
            if let Some((s, _)) = prelude(&rest, &mut r) {
                *out = s;
            }
            End::Last
        }
    }
}

/// Whether a list of media queries has one that applies.
pub fn applies(q: &str, m: &Media) -> bool {
    let q = q.trim();
    q.is_empty() || parts(q, ',').into_iter().any(|q| query(&tokens(&q.replace("<=", "\u{1}").replace(">=", "\u{2}")), m))
}

fn query(t: &[Tok], m: &Media) -> bool {
    let mut t = t;
    let mut not = false;
    let mut ok = true;
    match t.first() {
        Some(Tok::Ident(i)) if &**i == "not" && !matches!(t.get(1), Some(Tok::Func(..))) => {
            not = true;
            t = &t[1..];
        }
        Some(Tok::Ident(i)) if &**i == "only" => t = &t[1..],
        _ => {}
    }
    if let Some(Tok::Ident(kind)) = t.first() {
        if &**kind != "not" {
            ok = match &**kind {
                "all" => true,
                "print" => m.print,
                "screen" => !m.print,
                _ => false,
            };
            t = t[1..].strip_prefix(&[Tok::Ident("and".into())]).unwrap_or(&t[1..]);
        }
    }
    if !t.is_empty() {
        ok = ok && condition(t, &|t| feature(t, m));
    }
    ok != not
}

/// `and`, `or` and `not` over things in brackets.
fn condition(t: &[Tok], test: &dyn Fn(&Tok) -> bool) -> bool {
    let mut value = None;
    let mut op = "and";
    let mut not = false;
    for t in t {
        match t {
            Tok::Ident(i) if &**i == "not" => not = true,
            Tok::Ident(i) if &**i == "and" => op = "and",
            Tok::Ident(i) if &**i == "or" => op = "or",
            _ => {
                let inner = match t {
                    Tok::Func(n, a) if n.is_empty() && a.iter().any(|t| matches!(t, Tok::Func(..)) || matches!(t, Tok::Ident(i) if &**i == "not")) && !a.contains(&Tok::Delim(':')) => condition(a, test),
                    _ => test(t),
                } != std::mem::take(&mut not);
                value = Some(match (value, op) {
                    (None, _) => inner,
                    (Some(v), "or") => v || inner,
                    (Some(v), _) => v && inner,
                });
            }
        }
    }
    value.unwrap_or(false)
}

fn feature(t: &Tok, m: &Media) -> bool {
    let Tok::Func(_, t) = t else { return false };
    let px = |t: &Tok| match t {
        Tok::Dim(v, Unit::Px) => Some(*v),
        Tok::Dim(v, Unit::Em | Unit::Rem) => Some(v * 16.0),
        Tok::Num(v) => Some(*v),
        _ => None,
    };
    let of = |n: &str| match n {
        "width" | "device-width" | "inline-size" => Some(m.width),
        "height" | "device-height" | "block-size" => Some(m.height),
        "aspect-ratio" | "device-aspect-ratio" => Some(m.width / m.height),
        _ => None,
    };
    match &t[..] {
        // As a range: `400px <= width <= 700px`.
        [a, rest @ ..] if matches!(rest.first(), Some(Tok::Delim('<' | '>' | '\u{1}' | '\u{2}' | '='))) => {
            let value = |t: &Tok| t.ident().and_then(of).or_else(|| px(t));
            let mut last = value(a);
            let mut ok = true;
            for r in rest.chunks(2) {
                let [Tok::Delim(op), b] = r else { return false };
                let (Some(x), Some(y)) = (last, value(b)) else { return false };
                ok &= match op {
                    '<' => x < y,
                    '>' => x > y,
                    '\u{1}' => x <= y,
                    '\u{2}' => x >= y,
                    _ => x == y,
                };
                last = Some(y);
            }
            ok
        }
        [Tok::Ident(n)] => of(n).is_some_and(|v| v > 0.0) || matches!(&**n, "color" | "any-pointer" | "grid" if &**n != "grid"),
        [Tok::Ident(n), Tok::Delim(':'), v @ ..] => {
            let Some(first) = v.first() else { return false };
            if let Some((least, name)) = n.strip_prefix("min-").map(|n| (true, n)).or(n.strip_prefix("max-").map(|n| (false, n))) {
                if let Some(have) = of(name) {
                    let want = if let [Tok::Num(a), Tok::Slash, Tok::Num(b)] = v { Some(a / b) } else { px(first) };
                    return want.is_some_and(|w| if least { have >= w } else { have <= w });
                }
                return match name {
                    // Paper has a good resolution, and many colours.
                    "resolution" | "device-pixel-ratio" | "webkit-device-pixel-ratio" => least,
                    "color" => least,
                    _ => false,
                };
            }
            if let Some((_, v)) = m.features.iter().find(|f| f.0 == **n) {
                return first.ident() == Some(&v.to_ascii_lowercase()[..]);
            }
            match (&**n, first) {
                ("orientation", Tok::Ident(o)) => (&**o == "landscape") == (m.width > m.height),
                ("width", v) => px(v) == Some(m.width),
                ("height", v) => px(v) == Some(m.height),
                ("prefers-color-scheme", Tok::Ident(o)) => &**o == "light",
                ("prefers-reduced-motion", Tok::Ident(o)) => &**o == "no-preference",
                ("hover" | "any-hover" | "pointer" | "any-pointer" | "scripting" | "update", Tok::Ident(o)) => &**o == "none",
                ("color-gamut", Tok::Ident(o)) => &**o == "srgb",
                ("display-mode", Tok::Ident(o)) => &**o == "browser",
                ("prefers-contrast" | "forced-colors" | "inverted-colors", Tok::Ident(o)) => matches!(&**o, "no-preference" | "none"),
                _ => false,
            }
        }
        _ => false,
    }
}

fn supports(q: &str) -> bool {
    condition(&tokens(q), &|t| match t {
        Tok::Func(n, a) if n.is_empty() => match &a[..] {
            [Tok::Ident(n), Tok::Delim(':'), ..] => n.starts_with("--") || super::style::knows(n),
            _ => false,
        },
        Tok::Func(n, _) => &**n == "selector",
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(s: &str) -> Sheet {
        let mut h = Sheet::default();
        h.add(s, &Media { width: 600.0, height: 900.0, ..Media::default() }, &|u| (u == "a.css").then(|| "i { top: 1px }".into()));
        h
    }

    #[test]
    fn values() {
        assert_eq!(tokens("10px -2.5em 50% #Fff"), [Tok::Dim(10.0, Unit::Px), Tok::Dim(-2.5, Unit::Em), Tok::Pct(0.5), Tok::Hash("Fff".into())]);
        assert_eq!(tokens("url( a b.png ) url('x)y')"), [Tok::Url("a b.png".into()), Tok::Url("x)y".into())]);
        assert_eq!(tokens("calc(100% - 1in)"), [Tok::Func("calc".into(), vec![Tok::Pct(1.0), Tok::Delim('-'), Tok::Dim(96.0, Unit::Px)])]);
        assert_eq!(tokens("\"\\201C\" 'a\\'b'"), [Tok::Str("\u{201C}".into()), Tok::Str("a'b".into())]);
    }

    #[test]
    fn backslashes_at_the_end() {
        let s = sheet(":*o\\ { top: 0 } a\\\n{ top: 0 } b { top: 1px\\\n; left: 2px } c\\.d { top: 0 }");
        assert!(s.rules.iter().any(|r| r.sel.parts[0].0 == [Simple::Tag("c.d".into())]), "{:?}", s.rules);
        // Nor does a comment without an end lead past the text.
        sheet("a { --x: { /* ");
        for t in ["\\", "a\\", "1\\", "a \\\n b", "url(\\", "#\\", "'\\"] {
            assert!(tokens(t).len() < 5, "{t:?}");
        }
    }

    #[test]
    fn rules_far_within_rules() {
        // Each names the one around it twice.
        let s = sheet(&format!(".a {{ {}top: 0{}", "& & { color: red; ".repeat(30), "}".repeat(31)));
        assert!(s.rules.len() > 8 && s.nested < 1 << 18, "{} {}", s.rules.len(), s.nested);
        let s = sheet(&format!(".a {{ {}top: 0{}", "b { color: red; ".repeat(30), "}".repeat(31)));
        assert_eq!(s.rules.iter().map(|r| r.sel.weight).max(), Some((0, 1, 30)));
    }

    #[test]
    fn rules() {
        let s = sheet("@import 'a.css'; @import url(b.css); /* c */ p, .a > b:hover { color: red; margin:0 !important } @media screen { x { y: z } } @media print and (min-width: 500px) { q { top: 2px } } @media (width < 500px), (400px <= width <= 700px) { r { top: 0 } }");
        assert_eq!(s.rules.len(), 5);
        assert!(s.rules[1].decls[1].important && s.rules[1].decls.len() == 2);
        assert_eq!(s.rules[2].sel.weight, (0, 2, 1));
        let s = sheet(".a { color: red; &.b { color: blue } .c & { top: 0 } > p { left: 0 } @media print { right: 0 } } @page :first { margin: 1cm; @top-left { content: 'x' } } @layer l { a { top: 0 } } @supports (display: grid) and (not (display: what-ever-x)) { b { top: 0 } }");
        assert_eq!(s.pages[0].boxes[0].0, "top-left");
        assert_eq!(s.pages[0].pseudo, "first");
        assert!(s.rules.iter().any(|r| r.layer == 0));
        assert!(s.rules.iter().filter(|r| r.sel.weight == (0, 2, 0)).count() == 2, "{:?}", s.rules);
    }

    #[test]
    fn unfinished() {
        assert_eq!(sheet("a { color: red").rules.len(), 1);
        assert_eq!(declarations("color:red; top : 1px").len(), 2);
        assert_eq!(declarations("background:url(data:image/png;base64,AA==);top:0").len(), 2);
        sheet("}}}{{{ @media { @ : ; ");
        sheet("a { b { c { ");
    }
}
