//! The little JSON that styles are written in from CorelDRAW X6 on: objects
//! of strings and further objects.

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Text(String),
    Map(Vec<(String, Json)>),
}

impl Json {
    /// Reads an object from its brace on; also how many characters it has.
    pub fn parse(t: &[char]) -> Option<(Json, usize)> {
        let mut p = 0;
        let j = value(t, &mut p, 0)?;
        matches!(j, Json::Map(_)).then_some((j, p))
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Map(m) => m.iter().find(|e| e.0 == key).map(|e| &e.1),
            Json::Text(_) => None,
        }
    }

    /// The text at a path of keys.
    pub fn text(&self, path: &[&str]) -> Option<&str> {
        match path.iter().try_fold(self, |j, k| j.get(k))? {
            Json::Text(t) => Some(t),
            Json::Map(_) => None,
        }
    }

    pub fn num(&self, path: &[&str]) -> Option<f64> {
        self.text(path)?.trim().parse().ok().filter(|v: &f64| v.is_finite())
    }

    /// With the entries of another in place of its own.
    pub fn over(&self, top: &Json) -> Json {
        let (Json::Map(a), Json::Map(b)) = (self, top) else { return top.clone() };
        let mut m = a.clone();
        for (k, v) in b {
            match m.iter_mut().find(|e| e.0 == *k) {
                Some(e) => e.1 = e.1.over(v),
                None => m.push((k.clone(), v.clone())),
            }
        }
        Json::Map(m)
    }
}

fn skip(t: &[char], p: &mut usize) {
    while t.get(*p).is_some_and(|c| c.is_whitespace() || matches!(c, ',' | ':')) {
        *p += 1;
    }
}

fn string(t: &[char], p: &mut usize) -> Option<String> {
    if t.get(*p) != Some(&'"') {
        return None;
    }
    *p += 1;
    let mut s = String::new();
    loop {
        let c = *t.get(*p)?;
        *p += 1;
        match c {
            '"' => return Some(s),
            '\\' => {
                let c = *t.get(*p)?;
                *p += 1;
                match c {
                    'n' => s.push('\n'),
                    't' => s.push('\t'),
                    'u' => {
                        let code: String = t.get(*p..*p + 4)?.iter().collect();
                        *p += 4;
                        s.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                    }
                    c => s.push(c),
                }
            }
            c => s.push(c),
        }
    }
}

fn value(t: &[char], p: &mut usize, depth: u32) -> Option<Json> {
    skip(t, p);
    match *t.get(*p)? {
        '"' => string(t, p).map(Json::Text),
        open @ ('{' | '[') => {
            *p += 1;
            let mut m = Vec::new();
            loop {
                skip(t, p);
                if matches!(t.get(*p)?, '}' | ']') {
                    *p += 1;
                    return Some(Json::Map(m));
                }
                if depth > 30 || m.len() > 10_000 {
                    return None;
                }
                let key = if open == '{' { string(t, p)? } else { m.len().to_string() };
                m.push((key, value(t, p, depth + 1)?));
            }
        }
        _ => {
            let from = *p;
            while t.get(*p).is_some_and(|c| !c.is_whitespace() && !matches!(c, ',' | '}' | ']' | ':' | '"' | '{' | '[')) {
                *p += 1;
            }
            (*p > from).then(|| Json::Text(t[from..*p].iter().collect()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles() {
        let t: Vec<char> = r#"{"a": {"b": "1A", "c": 2.5}, "l": ["x", true]} tail"#.chars().collect();
        let (j, n) = Json::parse(&t).unwrap();
        assert_eq!((j.text(&["a", "b"]), j.num(&["a", "c"]), j.text(&["l", "1"]), t[n]), (Some("1A"), Some(2.5), Some("true"), ' '));
        assert!((0..n).all(|n| Json::parse(&t[..n]).is_none()));
        let top = Json::parse(&r#"{"a":{"c":"3"}}"#.chars().collect::<Vec<_>>()).unwrap().0;
        assert_eq!((j.over(&top).num(&["a", "c"]), j.over(&top).text(&["a", "b"])), (Some(3.0), Some("1A")));
        assert!(Json::parse(&"[".repeat(100_000).chars().collect::<Vec<_>>()).is_none());
    }
}
