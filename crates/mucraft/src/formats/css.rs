//! CSS selectors and the cascade (Selectors Level 3 subset): type,
//! universal, id, class and attribute selectors (`[a]`, `=`, `~=`, `|=`,
//! `^=`, `$=`, `*=`), structural pseudo-classes (`:first-child`,
//! `:last-child`, `:only-child`, `:nth-child(an+b)`, `:nth-last-child`,
//! `:first-of-type`, `:last-of-type`, `:nth-of-type`, `:empty`, `:root`,
//! `:not()`, `:link`, `:lang()`), the `::before` / `::after` pseudo-elements
//! and the descendant, child, adjacent and general sibling combinators;
//! specificity and `!important`; `@media` (screen rules apply) and
//! `@supports` blocks, `@import` lists.

use super::xml::Element;

#[derive(Clone, Debug, PartialEq)]
enum AttrOp {
    Exists,
    Eq,
    Includes,
    Dash,
    Prefix,
    Suffix,
    Substr,
}

#[derive(Clone, Debug, PartialEq)]
struct AttrSel {
    name: String,
    op: AttrOp,
    value: String,
    ci: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Pseudo {
    FirstChild,
    LastChild,
    OnlyChild,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
    Empty,
    Root,
    Link,
    Lang(String),
    Not(Box<Compound>),
    /// Dynamic or unknown pseudo-classes never match (static rendering).
    Never,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    tag: Option<String>,
    ids: Vec<String>,
    classes: Vec<String>,
    attrs: Vec<AttrSel>,
    pseudos: Vec<Pseudo>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Comb {
    Descendant,
    Child,
    Adjacent,
    Sibling,
}

/// A complex selector: compounds left to right with the combinators
/// between them, and an optional pseudo-element.
#[derive(Clone, Debug, PartialEq)]
pub struct Complex {
    parts: Vec<Compound>,
    combs: Vec<Comb>,
    pub pseudo_element: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Decl {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub sel: Complex,
    /// (ids, classes/attributes/pseudo-classes, types).
    pub spec: (u32, u32, u32),
    pub order: usize,
    pub decls: Vec<Decl>,
}

#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    /// `@import` URLs, in order.
    pub imports: Vec<String>,
    /// What `@font-face` and `@page` blocks say.
    pub faces: Vec<Vec<(String, String)>>,
    pub page: Vec<(String, String)>,
}

thread_local! {
    /// Documents are laid out for paper, not for a screen.
    pub static PRINT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// ---------------------------------------------------------------------------
// Parsing

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_' || c as u32 >= 0x80 || c == '\\'
}

struct P<'a> {
    s: &'a [char],
    i: usize,
}

impl P<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn ident(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.i += 1;
                if let Some(n) = self.peek() {
                    out.push(n);
                    self.i += 1;
                }
                continue;
            }
            if !ident_char(c) {
                break;
            }
            out.push(c);
            self.i += 1;
        }
        out
    }
    fn ws(&mut self) -> bool {
        let start = self.i;
        while self.peek().is_some_and(char::is_whitespace) {
            self.i += 1;
        }
        self.i > start
    }
    /// The text up to the matching `)` (not consumed).
    fn paren(&mut self) -> String {
        let mut depth = 0;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => break,
                ')' => depth -= 1,
                _ => {}
            }
            out.push(c);
            self.i += 1;
        }
        out
    }
}

/// `an+b` (also `odd`, `even`, `n`, `-n+3`, `5`).
fn parse_nth(s: &str) -> Option<(i32, i32)> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match t.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    match t.find('n') {
        Some(i) => {
            let a = match &t[..i] {
                "" | "+" => 1,
                "-" => -1,
                x => x.parse().ok()?,
            };
            let b = if i + 1 < t.len() { t[i + 1..].parse().ok()? } else { 0 };
            Some((a, b))
        }
        None => Some((0, t.parse().ok()?)),
    }
}

fn parse_compound(p: &mut P, pe: &mut Option<String>) -> Option<Compound> {
    let mut c = Compound::default();
    let mut any = false;
    if p.peek() == Some('*') {
        p.i += 1;
        any = true;
    } else if p.peek().is_some_and(ident_char) {
        let t = p.ident();
        if !t.is_empty() {
            // Namespace prefixes (`svg|rect`) are ignored.
            let t = if p.peek() == Some('|') {
                p.i += 1;
                p.ident()
            } else {
                t
            };
            c.tag = Some(t.to_ascii_lowercase());
            any = true;
        }
    }
    loop {
        match p.peek() {
            Some('#') => {
                p.i += 1;
                c.ids.push(p.ident());
            }
            Some('.') => {
                p.i += 1;
                c.classes.push(p.ident());
            }
            Some('[') => {
                p.i += 1;
                p.ws();
                let name = p.ident().to_ascii_lowercase();
                p.ws();
                let op = match p.peek() {
                    Some(']') => AttrOp::Exists,
                    Some('=') => AttrOp::Eq,
                    Some('~') => AttrOp::Includes,
                    Some('|') => AttrOp::Dash,
                    Some('^') => AttrOp::Prefix,
                    Some('$') => AttrOp::Suffix,
                    Some('*') => AttrOp::Substr,
                    _ => return None,
                };
                let mut value = String::new();
                let mut ci = false;
                if op != AttrOp::Exists {
                    p.i += if op == AttrOp::Eq { 1 } else { 2 };
                    p.ws();
                    match p.peek() {
                        Some(q @ ('"' | '\'')) => {
                            p.i += 1;
                            while let Some(ch) = p.peek() {
                                p.i += 1;
                                if ch == q {
                                    break;
                                }
                                if ch == '\\' {
                                    if let Some(n) = p.peek() {
                                        value.push(n);
                                        p.i += 1;
                                    }
                                    continue;
                                }
                                value.push(ch);
                            }
                        }
                        _ => value = p.ident(),
                    }
                    p.ws();
                    if matches!(p.peek(), Some('i' | 'I')) {
                        p.i += 1;
                        ci = true;
                        p.ws();
                    } else if matches!(p.peek(), Some('s' | 'S')) {
                        p.i += 1;
                        p.ws();
                    }
                }
                if p.peek() != Some(']') {
                    return None;
                }
                p.i += 1;
                c.attrs.push(AttrSel { name, op, value, ci });
            }
            Some(':') => {
                p.i += 1;
                if p.peek() == Some(':') {
                    p.i += 1;
                    *pe = Some(p.ident().to_ascii_lowercase());
                    continue;
                }
                let name = p.ident().to_ascii_lowercase();
                let arg = if p.peek() == Some('(') {
                    p.i += 1;
                    let a = p.paren();
                    if p.peek() == Some(')') {
                        p.i += 1;
                    }
                    Some(a)
                } else {
                    None
                };
                let ps = match (name.as_str(), arg) {
                    ("first-child", None) => Pseudo::FirstChild,
                    ("last-child", None) => Pseudo::LastChild,
                    ("only-child", None) => Pseudo::OnlyChild,
                    ("first-of-type", None) => Pseudo::FirstOfType,
                    ("last-of-type", None) => Pseudo::LastOfType,
                    ("only-of-type", None) => Pseudo::OnlyOfType,
                    ("empty", None) => Pseudo::Empty,
                    ("root", None) => Pseudo::Root,
                    ("link" | "any-link", None) => Pseudo::Link,
                    // Legacy single-colon pseudo-elements.
                    ("before" | "after" | "first-letter" | "first-line", None) => {
                        *pe = Some(name.clone());
                        continue;
                    }
                    ("nth-child", Some(a)) => parse_nth(a.split(" of ").next().unwrap_or("")).map(|(a, b)| Pseudo::NthChild(a, b)).unwrap_or(Pseudo::Never),
                    ("nth-last-child", Some(a)) => parse_nth(&a).map(|(a, b)| Pseudo::NthLastChild(a, b)).unwrap_or(Pseudo::Never),
                    ("nth-of-type", Some(a)) => parse_nth(&a).map(|(a, b)| Pseudo::NthOfType(a, b)).unwrap_or(Pseudo::Never),
                    ("nth-last-of-type", Some(a)) => parse_nth(&a).map(|(a, b)| Pseudo::NthLastOfType(a, b)).unwrap_or(Pseudo::Never),
                    ("lang", Some(a)) => Pseudo::Lang(a.trim().to_ascii_lowercase()),
                    ("not", Some(a)) => {
                        let chars: Vec<char> = a.trim().chars().collect();
                        let mut q = P { s: &chars, i: 0 };
                        let mut ignore = None;
                        match parse_compound(&mut q, &mut ignore) {
                            Some(inner) if q.i == chars.len() => Pseudo::Not(Box::new(inner)),
                            _ => Pseudo::Never,
                        }
                    }
                    ("is" | "where" | "matches" | "any", Some(_)) => Pseudo::Never,
                    _ => Pseudo::Never,
                };
                c.pseudos.push(ps);
            }
            _ => break,
        }
        any = true;
    }
    any.then_some(c)
}

/// Parses one complex selector (no commas).
pub fn parse_complex(s: &str) -> Option<Complex> {
    let chars: Vec<char> = s.trim().chars().collect();
    let mut p = P { s: &chars, i: 0 };
    let mut parts = Vec::new();
    let mut combs = Vec::new();
    let mut pe = None;
    loop {
        let c = parse_compound(&mut p, &mut pe)?;
        parts.push(c);
        let ws = p.ws();
        let comb = match p.peek() {
            None => break,
            Some('>') => {
                p.i += 1;
                Comb::Child
            }
            Some('+') => {
                p.i += 1;
                Comb::Adjacent
            }
            Some('~') => {
                p.i += 1;
                Comb::Sibling
            }
            Some(_) if ws => Comb::Descendant,
            Some(_) => return None,
        };
        p.ws();
        combs.push(comb);
        // A pseudo-element ends the selector.
        if pe.is_some() {
            return None;
        }
    }
    Some(Complex { parts, combs, pseudo_element: pe })
}

fn specificity(c: &Complex) -> (u32, u32, u32) {
    let mut s = (0, 0, 0);
    fn add(s: &mut (u32, u32, u32), c: &Compound) {
        s.0 += c.ids.len() as u32;
        s.1 += (c.classes.len() + c.attrs.len()) as u32;
        for p in &c.pseudos {
            match p {
                Pseudo::Not(inner) => add(s, inner),
                _ => s.1 += 1,
            }
        }
        if c.tag.is_some() {
            s.2 += 1;
        }
    }
    for p in &c.parts {
        add(&mut s, p);
    }
    if c.pseudo_element.is_some() {
        s.2 += 1;
    }
    s
}

/// Parses a declaration block (also a `style` attribute).
pub fn parse_declarations(s: &str) -> Vec<Decl> {
    let mut out = Vec::new();
    // Split on `;` outside quotes and parentheses.
    let mut cur = String::new();
    let mut quote = None;
    let mut depth = 0;
    let mut parts = Vec::new();
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ';') if depth <= 0 => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    parts.push(cur);
    for d in parts {
        let Some((k, v)) = d.split_once(':') else { continue };
        let name = k.trim().to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let mut value = v.trim().to_string();
        let mut important = false;
        if let Some(i) = value.to_ascii_lowercase().rfind("!important") {
            value.truncate(i);
            value = value.trim().to_string();
            important = true;
        }
        out.push(Decl { name, value, important });
    }
    out
}

/// Whether a media query list applies to an on-screen reader.
pub fn media_applies(q: &str) -> bool {
    let q = q.to_ascii_lowercase();
    q.split(',').any(|m| {
        let m = m.trim();
        let negated = m.starts_with("not ");
        let m = m.trim_start_matches("not ").trim_start_matches("only ").trim();
        let ty = m.split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
        let base = match ty {
            "" | "all" => true,
            "screen" => !PRINT.get(),
            "print" => PRINT.get(),
            // amzn-kf8, amzn-mobi and other reader-specific types.
            _ => false,
        };
        // Feature queries (min-width …) are taken as true.
        base != negated
    })
}

impl Stylesheet {
    pub fn parse(text: &str) -> Stylesheet {
        let mut sheet = Stylesheet::default();
        let mut order = 0;
        // Comments out, CDO/CDC out.
        let mut t = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(i) = rest.find("/*") {
            t.push_str(&rest[..i]);
            rest = rest[i + 2..].find("*/").map(|j| &rest[i + 2 + j + 2..]).unwrap_or("");
        }
        t.push_str(rest);
        let t = t.replace("<!--", " ").replace("-->", " ");
        sheet.parse_block(&t, &mut order, 0);
        sheet
    }

    fn parse_block(&mut self, t: &str, order: &mut usize, depth: u32) {
        let b = t.as_bytes();
        let mut i = 0;
        while i < b.len() {
            // Prelude up to `{` or `;`.
            let start = i;
            let mut quote = 0u8;
            while i < b.len() {
                let c = b[i];
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                } else if c == b'{' || c == b';' {
                    break;
                }
                i += 1;
            }
            let prelude = t[start..i.min(t.len())].trim();
            if i >= b.len() {
                break;
            }
            if b[i] == b';' {
                // `@import url(x);` / `@charset`.
                if let Some(rest) = prelude.strip_prefix("@import") {
                    let rest = rest.trim();
                    let url = rest
                        .strip_prefix("url(")
                        .map(|r| r.split(')').next().unwrap_or(""))
                        .unwrap_or_else(|| rest.split_whitespace().next().unwrap_or(""))
                        .trim()
                        .trim_matches(|c| c == '"' || c == '\'');
                    if !url.is_empty() {
                        self.imports.push(url.to_string());
                    }
                }
                i += 1;
                continue;
            }
            // The block, to its matching `}`.
            let body_start = i + 1;
            let mut depth_b = 1;
            i += 1;
            let mut quote = 0u8;
            while i < b.len() && depth_b > 0 {
                let c = b[i];
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                } else if c == b'{' {
                    depth_b += 1;
                } else if c == b'}' {
                    depth_b -= 1;
                }
                i += 1;
            }
            let body = &t[body_start..(i.saturating_sub(1)).max(body_start).min(t.len())];
            if let Some(at) = prelude.strip_prefix('@') {
                let name: String = at.chars().take_while(|c| c.is_alphanumeric() || *c == '-').collect();
                let cond = &at[name.len()..];
                match name.to_ascii_lowercase().as_str() {
                    "media" if depth < 8 && media_applies(cond) => self.parse_block(body, order, depth + 1),
                    "font-face" => self.faces.push(parse_declarations(body).into_iter().map(|d| (d.name, d.value)).collect()),
                    "page" if cond.trim().is_empty() => self.page.extend(parse_declarations(body).into_iter().map(|d| (d.name, d.value))),
                    "supports" | "document" | "layer" | "container" if depth < 8 => self.parse_block(body, order, depth + 1),
                    _ => {}
                }
                continue;
            }
            let decls = parse_declarations(body);
            for sel in prelude.split(',') {
                if let Some(c) = parse_complex(sel) {
                    *order += 1;
                    self.rules.push(Rule { spec: specificity(&c), sel: c, order: *order, decls: decls.clone() });
                }
            }
        }
    }

    /// The declarations that apply to `e` (with its ancestors, root first),
    /// in cascade order (later ones win), then `inline` (a style attribute).
    pub fn cascade(&self, e: &Element, anc: &[&Element], pseudo: Option<&str>, inline: Option<&str>) -> Vec<(String, String)> {
        let mut hits: Vec<(&Rule, bool)> = Vec::new();
        for r in &self.rules {
            if r.sel.pseudo_element.as_deref() == pseudo && matches(&r.sel, e, anc) {
                hits.push((r, false));
            }
        }
        // Normal rules by specificity and order, then the inline style, then
        // !important rules, then important inline declarations.
        hits.sort_by_key(|(r, _)| (r.spec, r.order));
        let mut out = Vec::new();
        let inline = inline.map(parse_declarations).unwrap_or_default();
        for (r, _) in &hits {
            out.extend(r.decls.iter().filter(|d| !d.important).map(|d| (d.name.clone(), d.value.clone())));
        }
        out.extend(inline.iter().filter(|d| !d.important).map(|d| (d.name.clone(), d.value.clone())));
        for (r, _) in &hits {
            out.extend(r.decls.iter().filter(|d| d.important).map(|d| (d.name.clone(), d.value.clone())));
        }
        out.extend(inline.iter().filter(|d| d.important).map(|d| (d.name.clone(), d.value.clone())));
        out
    }
}

// ---------------------------------------------------------------------------
// Matching

fn attr_ci<'a>(e: &'a Element, name: &str) -> Option<&'a str> {
    e.attrs.iter().find(|(k, _)| {
        let local = k.rsplit(':').next().unwrap_or(k);
        local.eq_ignore_ascii_case(name)
    }).map(|(_, v)| v.as_str())
}

fn nth(a: i32, b: i32, pos: i32) -> bool {
    // pos is 1-based: is there n >= 0 with a*n + b == pos?
    if a == 0 {
        return pos == b;
    }
    let d = pos - b;
    d % a == 0 && d / a >= 0
}

fn siblings<'a>(e: &Element, parent: Option<&'a Element>) -> Option<(Vec<&'a Element>, usize)> {
    let p = parent?;
    let sib: Vec<&Element> = p.elements().collect();
    let i = sib.iter().position(|x| std::ptr::eq(*x, e))?;
    Some((sib, i))
}

fn match_compound(c: &Compound, e: &Element, anc: &[&Element]) -> bool {
    if let Some(t) = &c.tag {
        if !e.tag().eq_ignore_ascii_case(t) {
            return false;
        }
    }
    for id in &c.ids {
        if attr_ci(e, "id") != Some(id.as_str()) {
            return false;
        }
    }
    if !c.classes.is_empty() {
        let cls = attr_ci(e, "class").unwrap_or("");
        if !c.classes.iter().all(|k| cls.split_whitespace().any(|x| x == k)) {
            return false;
        }
    }
    for a in &c.attrs {
        let Some(v) = attr_ci(e, &a.name) else { return false };
        let (v, want) = if a.ci { (v.to_lowercase(), a.value.to_lowercase()) } else { (v.to_string(), a.value.clone()) };
        let ok = match a.op {
            AttrOp::Exists => true,
            AttrOp::Eq => v == want,
            AttrOp::Includes => v.split_whitespace().any(|x| x == want),
            AttrOp::Dash => v == want || v.starts_with(&format!("{want}-")),
            AttrOp::Prefix => !want.is_empty() && v.starts_with(&want),
            AttrOp::Suffix => !want.is_empty() && v.ends_with(&want),
            AttrOp::Substr => !want.is_empty() && v.contains(&want),
        };
        if !ok {
            return false;
        }
    }
    if c.pseudos.is_empty() {
        return true;
    }
    let parent = anc.last().copied();
    let sib = siblings(e, parent);
    for p in &c.pseudos {
        let ok = match p {
            Pseudo::Root => anc.is_empty(),
            Pseudo::Empty => e.children.iter().all(|n| matches!(n, super::xml::Node::Text(t) if t.is_empty())),
            Pseudo::Link => e.tag() == "a" && attr_ci(e, "href").is_some(),
            Pseudo::Lang(l) => {
                let lang = std::iter::once(e).chain(anc.iter().rev().copied()).find_map(|x| attr_ci(x, "lang")).unwrap_or("").to_ascii_lowercase();
                lang == *l || lang.starts_with(&format!("{l}-"))
            }
            Pseudo::Not(inner) => !match_compound(inner, e, anc),
            Pseudo::Never => false,
            structural => {
                let Some((sib, i)) = &sib else { return false };
                let same: Vec<usize> = sib.iter().enumerate().filter(|(_, x)| x.tag() == e.tag()).map(|(k, _)| k).collect();
                let ti = same.iter().position(|&k| k == *i).unwrap_or(0);
                let (n, tn) = (sib.len() as i32, same.len() as i32);
                let (pos, tpos) = (*i as i32 + 1, ti as i32 + 1);
                match structural {
                    Pseudo::FirstChild => pos == 1,
                    Pseudo::LastChild => pos == n,
                    Pseudo::OnlyChild => n == 1,
                    Pseudo::NthChild(a, b) => nth(*a, *b, pos),
                    Pseudo::NthLastChild(a, b) => nth(*a, *b, n - pos + 1),
                    Pseudo::FirstOfType => tpos == 1,
                    Pseudo::LastOfType => tpos == tn,
                    Pseudo::OnlyOfType => tn == 1,
                    Pseudo::NthOfType(a, b) => nth(*a, *b, tpos),
                    Pseudo::NthLastOfType(a, b) => nth(*a, *b, tn - tpos + 1),
                    _ => false,
                }
            }
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Whether `e` (with ancestors `anc`, root first) matches the selector.
pub fn matches(c: &Complex, e: &Element, anc: &[&Element]) -> bool {
    match_from(c, c.parts.len() - 1, e, anc)
}

fn match_from(c: &Complex, k: usize, e: &Element, anc: &[&Element]) -> bool {
    if !match_compound(&c.parts[k], e, anc) {
        return false;
    }
    if k == 0 {
        return true;
    }
    match c.combs[k - 1] {
        Comb::Child => match anc.split_last() {
            Some((p, rest)) => match_from(c, k - 1, p, rest),
            None => false,
        },
        Comb::Descendant => (0..anc.len()).rev().any(|i| match_from(c, k - 1, anc[i], &anc[..i])),
        Comb::Adjacent | Comb::Sibling => {
            let Some((sib, i)) = siblings(e, anc.last().copied()) else { return false };
            if c.combs[k - 1] == Comb::Adjacent {
                i > 0 && match_from(c, k - 1, sib[i - 1], anc)
            } else {
                (0..i).rev().any(|j| match_from(c, k - 1, sib[j], anc))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::xml;

    fn doc() -> Element {
        xml::parse(r#"<html lang="en-GB"><body><div id="main" class="a b"><p class="x">one</p><p data-k="v-1">two</p><span>three</span><p>four</p></div><p>five</p><ul><li>1</li><li>2</li><li>3</li></ul></body></html>"#).unwrap()
    }

    /// Text of the elements matching `sel`.
    fn sel(root: &Element, s: &str) -> Vec<String> {
        let c = parse_complex(s).unwrap();
        let mut out = Vec::new();
        fn walk<'a>(e: &'a Element, anc: &mut Vec<&'a Element>, c: &Complex, out: &mut Vec<String>) {
            if matches(c, e, anc) {
                out.push(e.text());
            }
            anc.push(e);
            for ch in e.elements() {
                walk(ch, anc, c, out);
            }
            anc.pop();
        }
        walk(root, &mut Vec::new(), &c, &mut out);
        out
    }

    #[test]
    fn selectors() {
        let d = doc();
        assert_eq!(sel(&d, "div p"), vec!["one", "two", "four"]);
        assert_eq!(sel(&d, "body > p"), vec!["five"]);
        assert_eq!(sel(&d, "#main.a.b > p.x"), vec!["one"]);
        assert_eq!(sel(&d, "p[data-k]"), vec!["two"]);
        assert_eq!(sel(&d, "p[data-k|=v]"), vec!["two"]);
        assert_eq!(sel(&d, "p[data-k^=\"v-\"]"), vec!["two"]);
        assert_eq!(sel(&d, "p + span"), vec!["three"]);
        assert_eq!(sel(&d, "span ~ p"), vec!["four"]);
        assert_eq!(sel(&d, "li:first-child"), vec!["1"]);
        assert_eq!(sel(&d, "li:nth-child(2n+1)"), vec!["1", "3"]);
        assert_eq!(sel(&d, "li:last-child"), vec!["3"]);
        assert_eq!(sel(&d, "div p:last-of-type"), vec!["four"]);
        assert_eq!(sel(&d, "div > :not(p)"), vec!["three"]);
        assert_eq!(sel(&d, "p:lang(en)").len(), 4);
        assert_eq!(sel(&d, "a:hover"), Vec::<String>::new());
        assert_eq!(parse_complex("p::before").unwrap().pseudo_element.as_deref(), Some("before"));
    }

    #[test]
    fn cascade_order() {
        let sheet = Stylesheet::parse(
            "@import url(\"base.css\"); p { color: red } .x { color: blue } div p { color: green !important }
             @media print { p { color: black } } @media screen and (min-width: 1px) { p { margin: 1px } }
             @font-face { font-family: x } p { color: gray }",
        );
        assert_eq!(sheet.imports, vec!["base.css"]);
        let d = doc();
        let body = d.child("body").unwrap();
        let div = body.child("div").unwrap();
        let p = div.child("p").unwrap();
        let decls = sheet.cascade(p, &[&d, body, div], None, Some("color: orange"));
        let color = decls.iter().rev().find(|(k, _)| k == "color").unwrap();
        assert_eq!(color.1, "green");
        assert!(decls.iter().any(|(k, v)| k == "margin" && v == "1px"));
        assert!(!decls.iter().any(|(_, v)| v == "black"));
        // Without the important rule, the inline style wins over .x and p.
        let five = body.elements().find(|e| e.tag() == "p").unwrap();
        let decls = sheet.cascade(five, &[&d, body], None, Some("color: orange"));
        assert_eq!(decls.iter().rev().find(|(k, _)| k == "color").unwrap().1, "orange");
    }
}
