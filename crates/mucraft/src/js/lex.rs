//! Tokenizer: numbers (decimal, hex, octal, binary, separators), strings
//! with escapes, template literals, identifiers, punctuators, regular
//! expression literals (by context), comments; records line breaks for
//! automatic semicolon insertion.

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Num(f64),
    /// BigInt literal (`123n`).
    BigInt(super::bigint::BigInt),
    Str(String),
    /// Template literal: cooked strings, raw strings, expression sources.
    Template(Vec<String>, Vec<String>, Vec<String>),
    Ident(String),
    Punct(&'static str),
    /// Regular expression literal: (pattern, flags).
    Regex(String, String),
    Eof,
}

pub const PUNCTS: &[&str] = &[
    ">>>=", "...", "===", "!==", "**=", ">>>", "<<=", ">>=", "??=", "||=", "&&=", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "**", "++", "--",
    "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|",
    "^", "!", "~", "?", ":", "=", ".", "@", "#",
];

/// Can a `/` after this token start a regular expression literal?
fn regex_allowed(prev: Option<&Tok>) -> bool {
    match prev {
        None => true,
        Some(Tok::Num(_)) | Some(Tok::BigInt(_)) | Some(Tok::Str(_)) | Some(Tok::Regex(..)) | Some(Tok::Template(..)) => false,
        Some(Tok::Punct(p)) => !matches!(*p, ")" | "]" | "}" | "++" | "--"),
        Some(Tok::Ident(i)) => matches!(
            i.as_str(),
            "return" | "typeof" | "case" | "do" | "else" | "in" | "of" | "instanceof" | "new" | "delete" | "void" | "throw" | "yield" | "await"
        ),
        Some(Tok::Eof) => false,
    }
}

fn escape(b: &[char], i: &mut usize, out: &mut String) {
    // `b[*i]` is the character after the backslash.
    let c = b[*i];
    match c {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        'b' => out.push('\u{8}'),
        'f' => out.push('\u{c}'),
        'v' => out.push('\u{b}'),
        '0' if !b.get(*i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false) => out.push('\0'),
        'u' => {
            if b.get(*i + 1) == Some(&'{') {
                let end = (*i + 2..b.len()).find(|&k| b[k] == '}').unwrap_or(b.len());
                let h: String = b[*i + 2..end.min(b.len())].iter().collect();
                if let Some(ch) = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
                *i = end;
            } else if *i + 4 < b.len() {
                let h: String = b[*i + 1..*i + 5].iter().collect();
                let mut code = u32::from_str_radix(&h, 16).unwrap_or(0xFFFD);
                *i += 4;
                // Surrogate pairs.
                if (0xD800..0xDC00).contains(&code) && b.get(*i + 1) == Some(&'\\') && b.get(*i + 2) == Some(&'u') && *i + 6 < b.len() {
                    let h2: String = b[*i + 3..*i + 7].iter().collect();
                    if let Ok(lo) = u32::from_str_radix(&h2, 16) {
                        if (0xDC00..0xE000).contains(&lo) {
                            code = 0x10000 + ((code - 0xD800) << 10) + (lo - 0xDC00);
                            *i += 6;
                        }
                    }
                }
                out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
            }
        }
        'x' if *i + 2 < b.len() => {
            let h: String = b[*i + 1..*i + 3].iter().collect();
            if let Some(ch) = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                out.push(ch);
            }
            *i += 2;
        }
        '\n' => {}
        '\r' => {
            if b.get(*i + 1) == Some(&'\n') {
                *i += 1;
            }
        }
        o => out.push(o),
    }
}

/// Tokens and, for each, whether a line break precedes it.
pub fn lex(src: &str) -> Result<(Vec<Tok>, Vec<bool>), String> {
    let b: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    let mut nl = Vec::new();
    let mut saw_nl = false;
    // Hashbang.
    if b.starts_with(&['#', '!']) {
        while i < b.len() && b[i] != '\n' {
            i += 1;
        }
    }
    macro_rules! push {
        ($t:expr) => {{
            out.push($t);
            nl.push(saw_nl);
            saw_nl = false;
        }};
    }
    while i < b.len() {
        let c = b[i];
        if c == '\n' || c == '\r' || c == '\u{2028}' || c == '\u{2029}' {
            saw_nl = true;
            i += 1;
            continue;
        }
        if c.is_whitespace() || c == '\u{feff}' {
            i += 1;
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                if b[i] == '\n' {
                    saw_nl = true;
                }
                i += 1;
            }
            i += 2;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && b.get(i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false)) {
            let s = i;
            if c == '0' && matches!(b.get(i + 1), Some('x') | Some('X') | Some('o') | Some('O') | Some('b') | Some('B')) {
                let radix = match b[i + 1] {
                    'x' | 'X' => 16,
                    'o' | 'O' => 8,
                    _ => 2,
                };
                i += 2;
                let st = i;
                while i < b.len() && (b[i].is_digit(radix) || b[i] == '_') {
                    i += 1;
                }
                let h: String = b[st..i].iter().filter(|c| **c != '_').collect();
                let v = super::bigint::BigInt::from_digits(&h, radix).ok_or_else(|| format!("bad number literal 0{}{h}", b[st - 1]))?;
                if b.get(i) == Some(&'n') {
                    i += 1;
                    push!(Tok::BigInt(v));
                } else {
                    push!(Tok::Num(v.to_f64()));
                }
                continue;
            }
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == '.' || b[i] == '_') {
                i += 1;
            }
            if i < b.len() && (b[i] == 'e' || b[i] == 'E') {
                i += 1;
                if i < b.len() && (b[i] == '+' || b[i] == '-') {
                    i += 1;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let t: String = b[s..i].iter().filter(|c| **c != '_').collect();
            if b.get(i) == Some(&'n') {
                i += 1;
                let v = super::bigint::BigInt::from_digits(&t, 10).ok_or_else(|| format!("bad BigInt literal {t}n"))?;
                push!(Tok::BigInt(v));
                continue;
            }
            // Legacy octal (e.g. 0777).
            let v = if t.len() > 1 && t.starts_with('0') && t.chars().all(|c| c.is_digit(8)) { i64::from_str_radix(&t, 8).map(|v| v as f64).unwrap_or(0.0) } else { t.parse().map_err(|_| format!("bad number {t}"))? };
            push!(Tok::Num(v));
            continue;
        }
        if c == '"' || c == '\'' {
            let q = c;
            i += 1;
            let mut s = String::new();
            while i < b.len() && b[i] != q {
                if b[i] == '\\' && i + 1 < b.len() {
                    i += 1;
                    escape(&b, &mut i, &mut s);
                } else if b[i] == '\n' {
                    return Err("unterminated string literal".into());
                } else {
                    s.push(b[i]);
                }
                i += 1;
            }
            if i >= b.len() {
                return Err("unterminated string literal".into());
            }
            i += 1;
            push!(Tok::Str(s));
            continue;
        }
        if c == '`' {
            i += 1;
            let (mut cooked, mut raw, mut exprs) = (Vec::new(), Vec::new(), Vec::new());
            let (mut cur, mut cur_raw) = (String::new(), String::new());
            loop {
                let Some(&ch) = b.get(i) else { return Err("unterminated template literal".into()) };
                if ch == '`' {
                    i += 1;
                    break;
                }
                if ch == '\\' && i + 1 < b.len() {
                    cur_raw.push('\\');
                    cur_raw.push(b[i + 1]);
                    i += 1;
                    escape(&b, &mut i, &mut cur);
                    i += 1;
                    continue;
                }
                if ch == '$' && b.get(i + 1) == Some(&'{') {
                    i += 2;
                    let st = i;
                    let mut depth = 1;
                    while i < b.len() {
                        match b[i] {
                            '{' => depth += 1,
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            q @ ('"' | '\'' | '`') => {
                                i += 1;
                                while i < b.len() && b[i] != q {
                                    if b[i] == '\\' {
                                        i += 1;
                                    }
                                    i += 1;
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    exprs.push(b[st..i.min(b.len())].iter().collect());
                    cooked.push(std::mem::take(&mut cur));
                    raw.push(std::mem::take(&mut cur_raw));
                    i += 1;
                    continue;
                }
                let ch = if ch == '\r' {
                    if b.get(i + 1) == Some(&'\n') {
                        i += 1;
                    }
                    '\n'
                } else {
                    ch
                };
                cur.push(ch);
                cur_raw.push(ch);
                i += 1;
            }
            cooked.push(cur);
            raw.push(cur_raw);
            push!(Tok::Template(cooked, raw, exprs));
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' || c == '\\' {
            let s = i;
            let mut name = String::new();
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '$' || b[i] == '\u{200c}' || b[i] == '\u{200d}' || b[i] == '\\') {
                if b[i] == '\\' && b.get(i + 1) == Some(&'u') {
                    i += 1;
                    escape(&b, &mut i, &mut name);
                    i += 1;
                    continue;
                }
                name.push(b[i]);
                i += 1;
            }
            if i == s {
                return Err(format!("unexpected character '{c}'"));
            }
            push!(Tok::Ident(name));
            continue;
        }
        if c == '/' && regex_allowed(out.last()) {
            let mut j = i + 1;
            let mut in_class = false;
            let mut pat = String::new();
            loop {
                let Some(&ch) = b.get(j) else { return Err("unterminated regular expression".into()) };
                if ch == '\n' {
                    return Err("unterminated regular expression".into());
                }
                if ch == '\\' {
                    pat.push(ch);
                    if let Some(&n) = b.get(j + 1) {
                        pat.push(n);
                    }
                    j += 2;
                    continue;
                }
                if ch == '[' {
                    in_class = true;
                } else if ch == ']' {
                    in_class = false;
                } else if ch == '/' && !in_class {
                    break;
                }
                pat.push(ch);
                j += 1;
            }
            j += 1;
            let fs = j;
            while j < b.len() && b[j].is_alphanumeric() {
                j += 1;
            }
            push!(Tok::Regex(pat, b[fs..j].iter().collect()));
            i = j;
            continue;
        }
        let rest: String = b[i..(i + 4).min(b.len())].iter().collect();
        match PUNCTS.iter().find(|p| rest.starts_with(**p)) {
            // `a ?.5 : b` is a conditional, not optional chaining.
            Some(&"?.") if b.get(i + 2).map(|d| d.is_ascii_digit()).unwrap_or(false) => {
                push!(Tok::Punct("?"));
                i += 1;
            }
            Some(p) => {
                push!(Tok::Punct(p));
                i += p.chars().count();
            }
            None => return Err(format!("unexpected character '{c}'")),
        }
    }
    out.push(Tok::Eof);
    nl.push(saw_nl);
    Ok((out, nl))
}
