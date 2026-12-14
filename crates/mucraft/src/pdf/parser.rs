//! Object parser on top of the lexer.

use super::lexer::{find_bytes, is_whitespace, Lexer, Token};
use super::object::{Bytes, Dict, Name, ObjRef, Object, Stream};
use crate::error::{syntax, Result};
use std::sync::Arc;

const MAX_DEPTH: u32 = 256;

/// Parses one direct object. Handles `num gen R` references.
pub fn parse_object(lex: &mut Lexer<'_>) -> Result<Object> {
    let tok = lex.next_token();
    parse_from_token(lex, tok, 0)
}

fn parse_from_token<'a>(lex: &mut Lexer<'a>, tok: Token<'a>, depth: u32) -> Result<Object> {
    if depth > MAX_DEPTH {
        return syntax("object nesting too deep");
    }
    Ok(match tok {
        Token::Int(i) => {
            // Possible reference: int int R
            if i >= 0 && i <= u32::MAX as i64 {
                let save = lex.pos;
                if let Token::Int(g) = lex.next_token() {
                    if (0..=65535).contains(&g) {
                        if let Token::Keyword(b"R") = lex.next_token() {
                            return Ok(Object::Ref(ObjRef::new(i as u32, g as u16)));
                        }
                    }
                }
                lex.pos = save;
            }
            Object::Int(i)
        }
        Token::Real(r) => Object::Real(r),
        Token::String(s) => Object::String(Arc::from(s)),
        Token::Name(n) => Object::Name(Name::new(&n)),
        Token::ArrayOpen => {
            let mut v = Vec::new();
            loop {
                let t = lex.next_token();
                match t {
                    Token::ArrayClose => break,
                    Token::Eof => break,
                    Token::DictClose => break,
                    Token::Keyword(b"endobj") | Token::Keyword(b"stream") | Token::Keyword(b"endstream") => {
                        // Unterminated array: back off so the caller sees the keyword.
                        lex.pos -= match t {
                            Token::Keyword(k) => k.len(),
                            _ => 0,
                        };
                        break;
                    }
                    t => v.push(parse_from_token(lex, t, depth + 1)?),
                }
            }
            Object::Array(Arc::new(v))
        }
        Token::DictOpen => Object::Dict(Arc::new(parse_dict_body(lex, depth + 1)?)),
        Token::Keyword(k) => match k {
            b"true" => Object::Bool(true),
            b"false" => Object::Bool(false),
            b"null" => Object::Null,
            _ => return syntax(format!("unexpected keyword '{}'", String::from_utf8_lossy(k))),
        },
        Token::Eof => return syntax("unexpected end of data"),
        Token::ArrayClose | Token::DictClose | Token::BraceOpen | Token::BraceClose => {
            return syntax("unexpected delimiter")
        }
    })
}

/// Parses a dictionary body after the opening `<<`.
pub fn parse_dict_body(lex: &mut Lexer<'_>, depth: u32) -> Result<Dict> {
    let mut d = Dict::new();
    loop {
        let t = lex.next_token();
        match t {
            Token::DictClose | Token::Eof => break,
            Token::Name(key) => {
                let key = Name::new(&key);
                let vt = lex.next_token();
                match vt {
                    Token::DictClose => {
                        d.insert(key, Object::Null);
                        break;
                    }
                    Token::Keyword(b"endobj") | Token::Keyword(b"stream") => {
                        lex.pos -= if matches!(vt, Token::Keyword(b"endobj")) { 6 } else { 6 };
                        d.insert(key, Object::Null);
                        break;
                    }
                    Token::Name(_) => {
                        // Could be a value or (in broken files) the next key; PDF says it's a value.
                        let v = parse_from_token(lex, vt, depth)?;
                        d.insert(key, v);
                    }
                    vt => match parse_from_token(lex, vt, depth) {
                        Ok(v) => {
                            if !v.is_null() {
                                d.insert(key, v);
                            }
                        }
                        Err(_) => {}
                    },
                }
            }
            Token::Keyword(b"endobj") | Token::Keyword(b"stream") => {
                lex.pos -= 6;
                break;
            }
            _ => {
                // Garbage where a key should be: skip it.
            }
        }
    }
    Ok(d)
}

/// Result of parsing an indirect object definition.
pub struct IndirectObject {
    pub id: ObjRef,
    pub obj: Object,
    /// Offset just after the object (for scanning).
    pub end: usize,
}

/// Parses `num gen obj ... endobj` at `offset` of `buf`. `resolve_len`
/// resolves an indirect /Length value.
pub fn parse_indirect(
    buf: &Arc<[u8]>,
    offset: usize,
    resolve_len: &dyn Fn(ObjRef) -> Option<i64>,
) -> Result<IndirectObject> {
    let data: &[u8] = buf;
    let mut lex = Lexer::at(data, offset);
    let num = match lex.next_token() {
        Token::Int(n) if n >= 0 => n as u32,
        _ => return syntax("expected object number"),
    };
    let gen = match lex.next_token() {
        Token::Int(g) if g >= 0 => g.min(65535) as u16,
        _ => return syntax("expected generation number"),
    };
    match lex.next_token() {
        Token::Keyword(b"obj") => {}
        Token::Keyword(k) if k.starts_with(b"obj") => {
            lex.pos -= k.len() - 3;
        }
        _ => return syntax("expected 'obj'"),
    }
    let id = ObjRef::new(num, gen);
    let tok = lex.next_token();
    let obj = match tok {
        Token::Keyword(b"endobj") => {
            return Ok(IndirectObject { id, obj: Object::Null, end: lex.pos });
        }
        // Bare "stream" without dict is invalid; treat as null.
        t => parse_from_token(&mut lex, t, 0).unwrap_or(Object::Null),
    };
    let save = lex.pos;
    match lex.next_token() {
        Token::Keyword(b"stream") => {
            let dict = match obj {
                Object::Dict(d) => Arc::try_unwrap(d).unwrap_or_else(|d| (*d).clone()),
                _ => Dict::new(),
            };
            let (start, end, after) = locate_stream_data(data, lex.pos, &dict, resolve_len);
            let stream = Stream { dict, raw: Bytes::new(buf.clone(), start, end), id: Some(id) };
            Ok(IndirectObject { id, obj: Object::Stream(Arc::new(stream)), end: after })
        }
        Token::Keyword(b"endobj") => Ok(IndirectObject { id, obj, end: lex.pos }),
        _ => Ok(IndirectObject { id, obj, end: save }),
    }
}

/// Given the position right after the `stream` keyword, returns
/// (data start, data end, position after `endstream`).
fn locate_stream_data(
    data: &[u8],
    pos: usize,
    dict: &Dict,
    resolve_len: &dyn Fn(ObjRef) -> Option<i64>,
) -> (usize, usize, usize) {
    let mut start = pos;
    // Skip spaces some producers put before the EOL (not allowed but common).
    while start < data.len() && data[start] == b' ' {
        start += 1;
    }
    if data.get(start) == Some(&b'\r') {
        start += 1;
        if data.get(start) == Some(&b'\n') {
            start += 1;
        }
    } else if data.get(start) == Some(&b'\n') {
        start += 1;
    }
    let len = match dict.get(b"Length") {
        Some(Object::Int(n)) => Some(*n),
        Some(Object::Real(r)) => Some(*r as i64),
        Some(Object::Ref(r)) => resolve_len(*r),
        _ => None,
    };
    if let Some(len) = len {
        if len >= 0 {
            let end = start.saturating_add(len as usize);
            if end <= data.len() && endstream_follows(data, end) {
                let after = skip_endstream(data, end);
                return (start, end, after);
            }
        }
    }
    // Length missing or wrong: search for the endstream keyword.
    let search = find_bytes(data, b"endstream", start);
    let endobj = find_bytes(data, b"endobj", start);
    let mut end = match (search, endobj) {
        (Some(s), Some(e)) => s.min(e),
        (Some(s), None) => s,
        (None, Some(e)) => e,
        (None, None) => data.len(),
    };
    let after = skip_endstream(data, end);
    // Trim the EOL before endstream.
    if end > start && data[end - 1] == b'\n' {
        end -= 1;
        if end > start && data[end - 1] == b'\r' {
            end -= 1;
        }
    } else if end > start && data[end - 1] == b'\r' {
        end -= 1;
    }
    (start, end, after)
}

fn endstream_follows(data: &[u8], mut p: usize) -> bool {
    while p < data.len() && is_whitespace(data[p]) {
        p += 1;
    }
    data[p.min(data.len())..].starts_with(b"endstream") || data[p.min(data.len())..].starts_with(b"endobj")
}

fn skip_endstream(data: &[u8], mut p: usize) -> usize {
    while p < data.len() && is_whitespace(data[p]) {
        p += 1;
    }
    if data[p.min(data.len())..].starts_with(b"endstream") {
        p += 9;
    }
    let mut lex = Lexer::at(data, p);
    if lex.eat_keyword(b"endobj") {
        return lex.pos;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic() {
        let mut l = Lexer::new(b"<< /Type /Page /Kids [1 0 R 2 0 R] /N 3 /F 1.5 /S (x) /B true /Z null >>");
        let o = parse_object(&mut l).unwrap();
        let d = o.as_dict().unwrap();
        assert!(d.is_type(b"Page"));
        let kids = d.get(b"Kids").unwrap().as_array().unwrap();
        assert_eq!(kids[1].as_ref(), Some(ObjRef::new(2, 0)));
        assert_eq!(d.get_int(b"N"), Some(3));
        assert_eq!(d.get_f32(b"F"), Some(1.5));
        assert_eq!(d.get_bool(b"B"), Some(true));
        assert!(d.get(b"Z").is_none());
    }

    #[test]
    fn parse_indirect_stream() {
        let src: Arc<[u8]> = Arc::from(&b"5 0 obj\n<< /Length 5 >>\nstream\nHello\nendstream\nendobj\n"[..]);
        let io = parse_indirect(&src, 0, &|_| None).unwrap();
        assert_eq!(io.id, ObjRef::new(5, 0));
        let s = io.obj.as_stream().unwrap();
        assert_eq!(s.raw.as_slice(), b"Hello");
        // Wrong length is recovered.
        let src: Arc<[u8]> = Arc::from(&b"5 0 obj\n<< /Length 99 >>\nstream\r\nHello\r\nendstream\nendobj\n"[..]);
        let io = parse_indirect(&src, 0, &|_| None).unwrap();
        assert_eq!(io.obj.as_stream().unwrap().raw.as_slice(), b"Hello");
    }
}
