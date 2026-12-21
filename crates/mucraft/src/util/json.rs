//! JSON (RFC 8259): read and written.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    /// In the order that it is written.
    Obj(Vec<(String, Json)>),
}

impl From<&str> for Json {
    fn from(s: &str) -> Json {
        Json::Str(s.to_string())
    }
}

impl From<String> for Json {
    fn from(s: String) -> Json {
        Json::Str(s)
    }
}

impl From<bool> for Json {
    fn from(b: bool) -> Json {
        Json::Bool(b)
    }
}

impl From<usize> for Json {
    fn from(n: usize) -> Json {
        Json::Num(n as f64)
    }
}

impl Json {
    pub fn parse(s: &str) -> Result<Json, String> {
        let mut p = Parser { d: s.as_bytes(), at: 0 };
        let v = p.value(0)?;
        p.space();
        if p.at < p.d.len() { p.fail("nothing more") } else { Ok(v) }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Sets an entry of an object.
    pub fn set(&mut self, key: &str, v: Json) {
        if !matches!(self, Json::Obj(_)) {
            *self = Json::Obj(Vec::new());
        }
        if let Json::Obj(o) = self {
            match o.iter_mut().find(|(k, _)| k == key) {
                Some(e) => e.1 = v,
                None => o.push((key.to_string(), v)),
            }
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Json::Str(s) = self { Some(s) } else { None }
    }

    pub fn as_num(&self) -> Option<f64> {
        if let Json::Num(n) = self { Some(*n) } else { None }
    }

    pub fn as_bool(&self) -> Option<bool> {
        if let Json::Bool(b) = self { Some(*b) } else { None }
    }

    pub fn as_arr(&self) -> Option<&[Json]> {
        if let Json::Arr(a) = self { Some(a) } else { None }
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, deep: Option<usize>) -> fmt::Result {
        let line = |f: &mut fmt::Formatter<'_>, n: usize| if deep.is_some() { write!(f, "\n{:1$}", "", n * 2) } else { Ok(()) };
        let (n, below) = (deep.unwrap_or(0), deep.map(|n| n + 1));
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Num(v) if v.is_finite() => write!(f, "{v}"),
            Json::Num(_) => f.write_str("null"),
            Json::Str(s) => quoted(f, s),
            Json::Arr(a) if a.is_empty() => f.write_str("[]"),
            Json::Obj(o) if o.is_empty() => f.write_str("{}"),
            Json::Arr(a) => {
                f.write_str("[")?;
                for (i, v) in a.iter().enumerate() {
                    f.write_str(if i > 0 { "," } else { "" })?;
                    line(f, n + 1)?;
                    v.write(f, below)?;
                }
                line(f, n)?;
                f.write_str("]")
            }
            Json::Obj(o) => {
                f.write_str("{")?;
                for (i, (k, v)) in o.iter().enumerate() {
                    f.write_str(if i > 0 { "," } else { "" })?;
                    line(f, n + 1)?;
                    quoted(f, k)?;
                    f.write_str(if deep.is_some() { ": " } else { ":" })?;
                    v.write(f, below)?;
                }
                line(f, n)?;
                f.write_str("}")
            }
        }
    }
}

/// On one line, or with `{:#}` on many.
impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, f.alternate().then_some(0))
    }
}

fn quoted(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_str("\"")?;
    for c in s.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            c if c < ' ' => write!(f, "\\u{:04x}", c as u32)?,
            c => write!(f, "{c}")?,
        }
    }
    f.write_str("\"")
}

struct Parser<'a> {
    d: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn fail<T>(&self, want: &str) -> Result<T, String> {
        Err(format!("JSON: {want} expected at byte {}", self.at))
    }

    fn space(&mut self) {
        while matches!(self.d.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn take(&mut self, b: u8) -> bool {
        self.space();
        let is = self.d.get(self.at) == Some(&b);
        self.at += is as usize;
        is
    }

    fn value(&mut self, depth: u32) -> Result<Json, String> {
        self.space();
        if depth > 100 {
            return self.fail("less depth");
        }
        for (word, v) in [("null", Json::Null), ("true", Json::Bool(true)), ("false", Json::Bool(false))] {
            if self.d[self.at..].starts_with(word.as_bytes()) {
                self.at += word.len();
                return Ok(v);
            }
        }
        match self.d.get(self.at) {
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b'[') => {
                self.at += 1;
                let mut out = Vec::new();
                if self.take(b']') {
                    return Ok(Json::Arr(out));
                }
                loop {
                    out.push(self.value(depth + 1)?);
                    if self.take(b']') {
                        return Ok(Json::Arr(out));
                    }
                    if !self.take(b',') {
                        return self.fail("a comma");
                    }
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut out = Vec::new();
                if self.take(b'}') {
                    return Ok(Json::Obj(out));
                }
                loop {
                    self.space();
                    let k = self.string()?;
                    if !self.take(b':') {
                        return self.fail("a colon");
                    }
                    out.push((k, self.value(depth + 1)?));
                    if self.take(b'}') {
                        return Ok(Json::Obj(out));
                    }
                    if !self.take(b',') {
                        return self.fail("a comma");
                    }
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let from = self.at;
                while matches!(self.d.get(self.at), Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
                    self.at += 1;
                }
                let v = std::str::from_utf8(&self.d[from..self.at]).ok().and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite());
                v.map_or_else(|| self.fail("a number"), |v| Ok(Json::Num(v)))
            }
            _ => self.fail("a value"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.d.get(self.at) != Some(&b'"') {
            return self.fail("a string");
        }
        self.at += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&b) = self.d.get(self.at) else { return self.fail("the end of a string") };
            self.at += 1;
            match b {
                b'"' => return Ok(String::from_utf8_lossy(&out).into_owned()),
                b'\\' => {
                    let e = self.d.get(self.at).copied().unwrap_or(0);
                    self.at += 1;
                    let c = match e {
                        b'"' | b'\\' | b'/' => e as char,
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut u = self.hex()?;
                            if (0xD800..0xDC00).contains(&u) && self.d[self.at..].starts_with(b"\\u") {
                                self.at += 2;
                                let low = self.hex()?;
                                u = if (0xDC00..0xE000).contains(&low) { 0x10000 + ((u - 0xD800) << 10) + (low - 0xDC00) } else { 0xFFFD };
                            }
                            char::from_u32(u).unwrap_or('\u{FFFD}')
                        }
                        _ => return self.fail("an escape"),
                    };
                    out.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                0..0x20 => return self.fail("no control character"),
                b => out.push(b),
            }
        }
    }

    fn hex(&mut self) -> Result<u32, String> {
        let v = self.d.get(self.at..self.at + 4).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u32::from_str_radix(h, 16).ok());
        self.at += 4;
        v.map_or_else(|| self.fail("four hexadecimal digits"), Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let s = r#"{"a":[1,-2.5,1000,true,null,[],{}],"b\n\"é😀":"\\ \t"}"#;
        let v = Json::parse(s).unwrap();
        assert_eq!(v.to_string(), s);
        assert_eq!(Json::parse(&format!("{v:#}")).unwrap(), v);
        assert_eq!(Json::parse(r#" "\ud83d\ude00\u0041" "#).unwrap(), Json::from("😀A"));
        assert_eq!(v.get("a").and_then(|a| a.as_arr()).map(|a| a.len()), Some(7));
        for bad in ["", "[1,]", "{1:2}", "\"a", "[1 2]", "1 2", "nul", "\"\\x\"", "-", &"[".repeat(1000)] {
            assert!(Json::parse(bad).is_err(), "{bad}");
        }
    }
}
