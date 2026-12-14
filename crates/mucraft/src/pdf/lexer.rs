//! Tokeniser for PDF syntax (file structure and content streams).

use std::borrow::Cow;

/// Character classes (ISO 32000-1 §7.2.2).
const WS: u8 = 1;
const DELIM: u8 = 2;

static CLASS: [u8; 256] = {
    let mut t = [0u8; 256];
    t[0] = WS;
    t[9] = WS;
    t[10] = WS;
    t[12] = WS;
    t[13] = WS;
    t[32] = WS;
    t[b'(' as usize] = DELIM;
    t[b')' as usize] = DELIM;
    t[b'<' as usize] = DELIM;
    t[b'>' as usize] = DELIM;
    t[b'[' as usize] = DELIM;
    t[b']' as usize] = DELIM;
    t[b'{' as usize] = DELIM;
    t[b'}' as usize] = DELIM;
    t[b'/' as usize] = DELIM;
    t[b'%' as usize] = DELIM;
    t
};

#[inline]
pub fn is_whitespace(c: u8) -> bool {
    CLASS[c as usize] == WS
}

#[inline]
pub fn is_delimiter(c: u8) -> bool {
    CLASS[c as usize] == DELIM
}

#[inline]
pub fn is_regular(c: u8) -> bool {
    CLASS[c as usize] == 0
}

#[derive(Debug, Clone, PartialEq)]
pub enum Token<'a> {
    Int(i64),
    Real(f64),
    String(Vec<u8>),
    Name(Cow<'a, [u8]>),
    Keyword(&'a [u8]),
    ArrayOpen,
    ArrayClose,
    DictOpen,
    DictClose,
    BraceOpen,
    BraceClose,
    Eof,
}

#[derive(Clone)]
pub struct Lexer<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

#[inline]
fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl<'a> Lexer<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Lexer { data, pos: 0 }
    }

    pub fn at(data: &'a [u8], pos: usize) -> Self {
        Lexer { data, pos: pos.min(data.len()) }
    }

    #[inline]
    pub fn peek_byte(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    #[inline]
    pub fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    /// Skips whitespace and comments.
    #[inline]
    pub fn skip_ws(&mut self) {
        let d = self.data;
        let mut p = self.pos;
        while p < d.len() {
            let c = d[p];
            if is_whitespace(c) {
                p += 1;
            } else if c == b'%' {
                while p < d.len() && d[p] != b'\n' && d[p] != b'\r' {
                    p += 1;
                }
            } else {
                break;
            }
        }
        self.pos = p;
    }

    pub fn next_token(&mut self) -> Token<'a> {
        self.skip_ws();
        let d = self.data;
        let Some(&c) = d.get(self.pos) else {
            return Token::Eof;
        };
        match c {
            b'/' => {
                self.pos += 1;
                Token::Name(self.lex_name())
            }
            b'(' => {
                self.pos += 1;
                Token::String(self.lex_string())
            }
            b'<' => {
                if d.get(self.pos + 1) == Some(&b'<') {
                    self.pos += 2;
                    Token::DictOpen
                } else {
                    self.pos += 1;
                    Token::String(self.lex_hex_string())
                }
            }
            b'>' => {
                if d.get(self.pos + 1) == Some(&b'>') {
                    self.pos += 2;
                    Token::DictClose
                } else {
                    // Stray '>': skip it and keep going.
                    self.pos += 1;
                    self.next_token()
                }
            }
            b'[' => {
                self.pos += 1;
                Token::ArrayOpen
            }
            b']' => {
                self.pos += 1;
                Token::ArrayClose
            }
            b'{' => {
                self.pos += 1;
                Token::BraceOpen
            }
            b'}' => {
                self.pos += 1;
                Token::BraceClose
            }
            b')' => {
                self.pos += 1;
                self.next_token()
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => self.lex_number(),
            _ => {
                let start = self.pos;
                let mut p = self.pos;
                while p < d.len() && is_regular(d[p]) {
                    p += 1;
                }
                if p == start {
                    p += 1;
                }
                self.pos = p;
                Token::Keyword(&d[start..p])
            }
        }
    }

    fn lex_number(&mut self) -> Token<'a> {
        let d = self.data;
        let start = self.pos;
        let mut p = self.pos;
        let mut neg = false;
        // Tolerate repeated signs ("--5", "+-3").
        while p < d.len() && (d[p] == b'-' || d[p] == b'+') {
            if d[p] == b'-' {
                neg = !neg;
            }
            p += 1;
        }
        let mut int: i64 = 0;
        let mut ndigits = 0;
        let mut overflow = false;
        while p < d.len() && d[p].is_ascii_digit() {
            if !overflow {
                match int.checked_mul(10).and_then(|v| v.checked_add((d[p] - b'0') as i64)) {
                    Some(v) => int = v,
                    None => overflow = true,
                }
            }
            p += 1;
            ndigits += 1;
        }
        let mut is_real = overflow;
        let mut frac = 0f64;
        if p < d.len() && d[p] == b'.' {
            is_real = true;
            p += 1;
            let mut scale = 0.1;
            while p < d.len() && d[p].is_ascii_digit() {
                frac += (d[p] - b'0') as f64 * scale;
                scale *= 0.1;
                p += 1;
                ndigits += 1;
            }
        }
        // Swallow junk glued to a number, e.g. "0.0.0" or "12-3".
        while p < d.len() && (d[p] == b'.' || d[p] == b'-' || d[p].is_ascii_digit()) && ndigits > 0 {
            p += 1;
        }
        if ndigits == 0 && p < d.len() && is_regular(d[p]) {
            // Not actually a number (e.g. "-foo"): lex as keyword.
            let mut q = start;
            while q < d.len() && is_regular(d[q]) {
                q += 1;
            }
            self.pos = q;
            return Token::Keyword(&d[start..q]);
        }
        self.pos = p;
        if is_real {
            let v = if overflow {
                // Re-parse with f64 for huge integers.
                std::str::from_utf8(&d[start..p])
                    .ok()
                    .and_then(|s| s.trim_start_matches(['+', '-']).parse::<f64>().ok())
                    .unwrap_or(0.0)
            } else {
                int as f64 + frac
            };
            Token::Real(if neg { -v } else { v })
        } else {
            Token::Int(if neg { -int } else { int })
        }
    }

    fn lex_name(&mut self) -> Cow<'a, [u8]> {
        let d = self.data;
        let start = self.pos;
        let mut p = self.pos;
        let mut has_escape = false;
        while p < d.len() && is_regular(d[p]) {
            if d[p] == b'#' {
                has_escape = true;
            }
            p += 1;
        }
        self.pos = p;
        let raw = &d[start..p];
        if !has_escape {
            return Cow::Borrowed(raw);
        }
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'#' {
                if let (Some(h), Some(l)) =
                    (raw.get(i + 1).and_then(|&c| hex_val(c)), raw.get(i + 2).and_then(|&c| hex_val(c)))
                {
                    out.push(h << 4 | l);
                    i += 3;
                    continue;
                }
            }
            out.push(raw[i]);
            i += 1;
        }
        Cow::Owned(out)
    }

    fn lex_string(&mut self) -> Vec<u8> {
        let d = self.data;
        let mut p = self.pos;
        let mut out = Vec::new();
        let mut depth = 1;
        while p < d.len() {
            let c = d[p];
            p += 1;
            match c {
                b'(' => {
                    depth += 1;
                    out.push(c);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(c);
                }
                b'\\' => {
                    let Some(&e) = d.get(p) else { break };
                    p += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'(' | b')' | b'\\' => out.push(e),
                        b'\r' => {
                            if d.get(p) == Some(&b'\n') {
                                p += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match d.get(p) {
                                    Some(&o @ b'0'..=b'7') => {
                                        v = v * 8 + (o - b'0') as u32;
                                        p += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        _ => out.push(e),
                    }
                }
                b'\r' => {
                    out.push(b'\n');
                    if d.get(p) == Some(&b'\n') {
                        p += 1;
                    }
                }
                _ => out.push(c),
            }
        }
        self.pos = p;
        out
    }

    fn lex_hex_string(&mut self) -> Vec<u8> {
        let d = self.data;
        let mut p = self.pos;
        let mut out = Vec::new();
        let mut hi: Option<u8> = None;
        while p < d.len() {
            let c = d[p];
            p += 1;
            if c == b'>' {
                break;
            }
            if let Some(v) = hex_val(c) {
                match hi.take() {
                    Some(h) => out.push(h << 4 | v),
                    None => hi = Some(v),
                }
            }
        }
        if let Some(h) = hi {
            out.push(h << 4);
        }
        self.pos = p;
        out
    }

    /// Reads an unsigned integer at the current position (after whitespace).
    pub fn read_uint(&mut self) -> Option<u64> {
        self.skip_ws();
        let d = self.data;
        let mut p = self.pos;
        let mut v: u64 = 0;
        let start = p;
        while p < d.len() && d[p].is_ascii_digit() {
            v = v.wrapping_mul(10).wrapping_add((d[p] - b'0') as u64);
            p += 1;
        }
        if p == start || p - start > 19 {
            return None;
        }
        self.pos = p;
        Some(v)
    }

    /// Checks whether the next keyword equals `kw` (consumes it if so).
    pub fn eat_keyword(&mut self, kw: &[u8]) -> bool {
        let save = self.pos;
        if let Token::Keyword(k) = self.next_token() {
            if k == kw {
                return true;
            }
        }
        self.pos = save;
        false
    }
}

/// Finds `needle` in `hay` starting at `from`.
pub fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() || hay.len() - from < needle.len() {
        return None;
    }
    let first = needle[0];
    let last_start = hay.len() - needle.len();
    let mut i = from;
    while i <= last_start {
        match hay[i..=last_start].iter().position(|&c| c == first) {
            None => return None,
            Some(off) => {
                i += off;
                if &hay[i..i + needle.len()] == needle {
                    return Some(i);
                }
                i += 1;
            }
        }
    }
    None
}

/// Finds the last occurrence of `needle` in `hay`.
pub fn rfind_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).rev().find(|&i| &hay[i..i + needle.len()] == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &[u8]) -> Vec<Token<'_>> {
        let mut l = Lexer::new(s);
        let mut v = Vec::new();
        loop {
            let t = l.next_token();
            if t == Token::Eof {
                break;
            }
            v.push(t);
        }
        v
    }

    #[test]
    fn numbers() {
        assert_eq!(
            toks(b"1 -2 +3 4.5 -.5 .25 6. --7"),
            vec![
                Token::Int(1),
                Token::Int(-2),
                Token::Int(3),
                Token::Real(4.5),
                Token::Real(-0.5),
                Token::Real(0.25),
                Token::Real(6.0),
                Token::Int(7)
            ]
        );
    }

    #[test]
    fn strings_and_names() {
        assert_eq!(toks(b"(a\\(b\\)c (nested)) <48 65 6c6>")[0], Token::String(b"a(b)c (nested)".to_vec()));
        assert_eq!(toks(b"<48 65 6c6>")[0], Token::String(b"Hel`".to_vec()));
        assert_eq!(toks(b"(\\101\\n\\\nx)")[0], Token::String(b"A\nx".to_vec()));
        assert_eq!(toks(b"/A#20B")[0], Token::Name(Cow::Owned(b"A B".to_vec())));
        assert_eq!(toks(b"<<>>[]{}"), vec![
            Token::DictOpen, Token::DictClose, Token::ArrayOpen, Token::ArrayClose, Token::BraceOpen, Token::BraceClose
        ]);
    }

    #[test]
    fn comments_and_keywords() {
        assert_eq!(toks(b"% hi\nobj endobj"), vec![Token::Keyword(b"obj"), Token::Keyword(b"endobj")]);
    }
}
