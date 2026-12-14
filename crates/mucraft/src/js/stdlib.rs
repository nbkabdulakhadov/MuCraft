//! Standard built-ins beyond the basics: `RegExp` and the regex-aware
//! string methods, `Date`, `JSON`, more `Array`, `String`, `Number`,
//! `Math`, `Object` and `Function` methods, and the error constructors.

use super::date;
use super::regex::Regex;
use super::{native, new_obj, num_to_str, strict_eq, Interp, Kind, Obj, ObjRc, Value, SYM};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or(Value::Undef)
}

fn new_arr(v: Vec<Value>) -> Value {
    new_obj("Array", Kind::Array(v))
}

fn arr_items(v: &Value) -> Option<Vec<Value>> {
    if let Value::Obj(o) = v {
        if let Kind::Array(a) = &o.borrow().kind {
            return Some(a.clone());
        }
    }
    None
}

fn regex_of(v: &Value) -> Option<Rc<Regex>> {
    if let Value::Obj(o) = v {
        if let Kind::RegExp(r) = &o.borrow().kind {
            return Some(r.clone());
        }
    }
    None
}

fn date_of(v: &Value) -> Option<f64> {
    if let Value::Obj(o) = v {
        if let Kind::Date(t) = o.borrow().kind {
            return Some(t);
        }
    }
    None
}

fn set_date(v: &Value, t: f64) -> Value {
    if let Value::Obj(o) = v {
        if let Kind::Date(d) = &mut o.borrow_mut().kind {
            *d = t;
        }
    }
    Value::Num(t)
}

fn chars(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn sub(c: &[char], a: usize, b: usize) -> String {
    c[a.min(c.len())..b.min(c.len())].iter().collect()
}

pub fn make_date(t: f64) -> Value {
    new_obj("Date", Kind::Date(t))
}

/// Expands `$&`, `` $` ``, `$'`, `$$`, `$n` and `$<name>` in a
/// replacement string.
fn expand(rep: &str, s: &[char], caps: &[Option<(usize, usize)>], names: &[(String, usize)]) -> String {
    let r: Vec<char> = rep.chars().collect();
    let (ma, mb) = caps[0].unwrap();
    let mut out = String::new();
    let mut i = 0;
    while i < r.len() {
        if r[i] == '$' && i + 1 < r.len() {
            match r[i + 1] {
                '$' => {
                    out.push('$');
                    i += 2;
                    continue;
                }
                '&' => {
                    out.push_str(&sub(s, ma, mb));
                    i += 2;
                    continue;
                }
                '`' => {
                    out.push_str(&sub(s, 0, ma));
                    i += 2;
                    continue;
                }
                '\'' => {
                    out.push_str(&sub(s, mb, s.len()));
                    i += 2;
                    continue;
                }
                '<' if !names.is_empty() => {
                    if let Some(end) = r[i + 2..].iter().position(|&c| c == '>') {
                        let name: String = r[i + 2..i + 2 + end].iter().collect();
                        if let Some((_, g)) = names.iter().find(|(n, _)| *n == name) {
                            if let Some((a, b)) = caps[*g] {
                                out.push_str(&sub(s, a, b));
                            }
                        }
                        i += end + 3;
                        continue;
                    }
                }
                d if d.is_ascii_digit() => {
                    let mut n = d.to_digit(10).unwrap() as usize;
                    let mut used = 2;
                    if let Some(d2) = r.get(i + 2).and_then(|c| c.to_digit(10)) {
                        let nn = n * 10 + d2 as usize;
                        if nn < caps.len() {
                            n = nn;
                            used = 3;
                        }
                    }
                    if n >= 1 && n < caps.len() {
                        if let Some((a, b)) = caps[n] {
                            out.push_str(&sub(s, a, b));
                        }
                        i += used;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(r[i]);
        i += 1;
    }
    out
}

/// The `groups` object of a match (undefined without named groups).
fn match_groups(s: &[char], caps: &[Option<(usize, usize)>], re: &Regex) -> Value {
    if re.names.is_empty() {
        return Value::Undef;
    }
    let g = new_obj("Object", Kind::Plain);
    if let Value::Obj(o) = &g {
        o.borrow_mut().class = "NullProto";
        for (n, i) in &re.names {
            o.borrow_mut().set_own(n, caps[*i].map(|(a, b)| Value::str(&sub(s, a, b))).unwrap_or(Value::Undef));
        }
    }
    g
}

fn match_array(s: &[char], input: &str, caps: &[Option<(usize, usize)>], re: &Regex, it: &mut Interp) -> Value {
    let items: Vec<Value> = caps.iter().map(|g| g.map(|(a, b)| Value::str(&sub(s, a, b))).unwrap_or(Value::Undef)).collect();
    let arr = new_arr(items);
    it.put(&arr, "index", Value::Num(caps[0].unwrap().0 as f64));
    it.put(&arr, "input", Value::str(input));
    it.put(&arr, "groups", match_groups(s, caps, re));
    if re.has_indices {
        let pair = |g: &Option<(usize, usize)>| g.map(|(a, b)| new_arr(vec![Value::Num(a as f64), Value::Num(b as f64)])).unwrap_or(Value::Undef);
        let ind = new_arr(caps.iter().map(pair).collect());
        let groups = if re.names.is_empty() {
            Value::Undef
        } else {
            let o = new_obj("Object", Kind::Plain);
            for (n, i) in &re.names {
                it.put(&o, n, pair(&caps[*i]));
            }
            o
        };
        it.put(&ind, "groups", groups);
        it.put(&arr, "indices", ind);
    }
    arr
}

fn json_quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// JSON.stringify state: indentation, replacer and the objects being
/// serialised (for cycle detection).
struct JsonOut {
    indent: String,
    replacer: Option<Value>,
    allow: Option<Vec<String>>,
    stack: Vec<*const RefCell<Obj>>,
}

/// SerializeJSONProperty: the JSON text of `holder[key]`, or None when the
/// value is skipped (undefined, functions, symbols).
fn json_prop(it: &mut Interp, out: &mut JsonOut, holder: &Value, key: &str, v: Value, cur: &str) -> Result<Option<String>, Value> {
    let mut v = v;
    if matches!(v, Value::Obj(_)) {
        let tj = it.get_r(&v, "toJSON")?;
        if tj.is_callable() {
            v = it.call(&tj, v.clone(), vec![Value::str(key)])?;
        }
    }
    if let Some(r) = out.replacer.clone() {
        v = it.call(&r, holder.clone(), vec![Value::str(key), v])?;
    }
    // Boxed primitives serialise as their value.
    if let Value::Obj(o) = &v {
        let unboxed = if let Kind::Boxed(x) = &o.borrow().kind { Some(x.clone()) } else { None };
        if let Some(x) = unboxed {
            v = match x {
                Value::Num(_) => Value::Num(it.to_prim_hint(&v, "number")?.to_num()),
                Value::Str(_) => Value::str(&it.to_prim_hint(&v, "string")?.to_str()),
                x => x,
            };
        }
    }
    match &v {
        Value::Undef => Ok(None),
        Value::Null => Ok(Some("null".into())),
        Value::Bool(b) => Ok(Some(b.to_string())),
        Value::Num(n) => Ok(Some(if n.is_finite() { num_to_str(*n) } else { "null".into() })),
        Value::BigInt(_) => Err(it.type_error("Do not know how to serialize a BigInt")),
        Value::Str(s) if s.starts_with(SYM) => Ok(None),
        Value::Str(s) => Ok(Some(json_quote(s))),
        Value::Obj(o) => {
            if v.is_callable() {
                return Ok(None);
            }
            if let Kind::Date(t) = o.borrow().kind {
                // Only reached without toJSON (e.g. deleted from the prototype).
                return Ok(Some(date::to_iso(t).map(|s| json_quote(&s)).unwrap_or_else(|| "null".into())));
            }
            let ptr = Rc::as_ptr(o);
            if out.stack.contains(&ptr) {
                return Err(it.type_error("Converting circular structure to JSON"));
            }
            if out.stack.len() > 512 {
                return Err(it.make_error("RangeError", "JSON nesting too deep"));
            }
            out.stack.push(ptr);
            let inner = format!("{cur}{}", out.indent);
            let (open_sep, close_sep, colon) = if out.indent.is_empty() { (String::new(), String::new(), ":") } else { (format!("\n{inner}"), format!("\n{cur}"), ": ") };
            let joiner = if out.indent.is_empty() { ",".to_string() } else { format!(",\n{inner}") };
            let is_array = matches!(o.borrow().kind, Kind::Array(_));
            let r = if is_array {
                let n = it.get_r(&v, "length")?.to_num() as usize;
                let mut parts = Vec::with_capacity(n);
                for i in 0..n {
                    let k = i.to_string();
                    let x = it.get_r(&v, &k)?;
                    parts.push(json_prop(it, out, &v, &k, x, &inner)?.unwrap_or_else(|| "null".into()));
                }
                if parts.is_empty() { "[]".to_string() } else { format!("[{open_sep}{}{close_sep}]", parts.join(&joiner)) }
            } else {
                let keys = match &out.allow {
                    Some(a) => a.clone(),
                    None => it.own_keys(&v),
                };
                let mut parts = Vec::new();
                for k in keys {
                    let x = it.get_r(&v, &k)?;
                    if let Some(s) = json_prop(it, out, &v, &k, x, &inner)? {
                        parts.push(format!("{}{colon}{s}", json_quote(&k)));
                    }
                }
                if parts.is_empty() { "{}".to_string() } else { format!("{{{open_sep}{}{close_sep}}}", parts.join(&joiner)) }
            };
            out.stack.pop();
            Ok(Some(r))
        }
    }
}

/// InternalizeJSONProperty: applies a JSON.parse reviver bottom-up.
fn json_revive(it: &mut Interp, reviver: &Value, holder: &Value, key: &str) -> Result<Value, Value> {
    let v = it.get_r(holder, key)?;
    if let Value::Obj(o) = &v {
        let keys = match &o.borrow().kind {
            Kind::Array(a) => (0..a.len()).map(|i| i.to_string()).collect(),
            _ => Vec::new(),
        };
        let keys = if keys.is_empty() { it.own_keys(&v) } else { keys };
        for k in keys {
            let nv = json_revive(it, reviver, &v, &k)?;
            if matches!(nv, Value::Undef) {
                let mut b = o.borrow_mut();
                b.props.retain(|(n, _)| **n != *k);
                if let (Kind::Array(arr), Ok(i)) = (&mut b.kind, k.parse::<usize>()) {
                    if i < arr.len() {
                        arr[i] = Value::Undef;
                    }
                }
            } else {
                it.put_r(&v, &k, nv)?;
            }
        }
    }
    it.call(reviver, holder.clone(), vec![Value::str(key), v])
}

struct JsonParser<'a> {
    c: &'a [char],
    p: usize,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self.p < self.c.len() && self.c[self.p].is_whitespace() {
            self.p += 1;
        }
    }
    fn value(&mut self, it: &mut Interp, depth: u32) -> Result<Value, String> {
        if depth > 256 {
            return Err("JSON nesting too deep".into());
        }
        self.ws();
        let c = *self.c.get(self.p).ok_or("unexpected end of JSON input")?;
        match c {
            '{' => {
                self.p += 1;
                let o = new_obj("Object", Kind::Plain);
                self.ws();
                if self.c.get(self.p) == Some(&'}') {
                    self.p += 1;
                    return Ok(o);
                }
                loop {
                    self.ws();
                    let Value::Str(k) = self.value(it, depth + 1)? else { return Err("expected string key".into()) };
                    self.ws();
                    if self.c.get(self.p) != Some(&':') {
                        return Err("expected ':'".into());
                    }
                    self.p += 1;
                    let v = self.value(it, depth + 1)?;
                    it.put(&o, &k, v);
                    self.ws();
                    match self.c.get(self.p) {
                        Some(',') => self.p += 1,
                        Some('}') => {
                            self.p += 1;
                            return Ok(o);
                        }
                        _ => return Err("expected ',' or '}'".into()),
                    }
                }
            }
            '[' => {
                self.p += 1;
                let mut v = Vec::new();
                self.ws();
                if self.c.get(self.p) == Some(&']') {
                    self.p += 1;
                    return Ok(new_arr(v));
                }
                loop {
                    v.push(self.value(it, depth + 1)?);
                    self.ws();
                    match self.c.get(self.p) {
                        Some(',') => self.p += 1,
                        Some(']') => {
                            self.p += 1;
                            return Ok(new_arr(v));
                        }
                        _ => return Err("expected ',' or ']'".into()),
                    }
                }
            }
            '"' => {
                self.p += 1;
                let mut s = String::new();
                loop {
                    let ch = *self.c.get(self.p).ok_or("unterminated string")?;
                    self.p += 1;
                    match ch {
                        '"' => return Ok(Value::str(&s)),
                        '\\' => {
                            let e = *self.c.get(self.p).ok_or("bad escape")?;
                            self.p += 1;
                            match e {
                                'n' => s.push('\n'),
                                't' => s.push('\t'),
                                'r' => s.push('\r'),
                                'b' => s.push('\u{8}'),
                                'f' => s.push('\u{c}'),
                                'u' => {
                                    let h: String = self.c.get(self.p..self.p + 4).ok_or("bad escape")?.iter().collect();
                                    self.p += 4;
                                    s.push(u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'));
                                }
                                o => s.push(o),
                            }
                        }
                        o => s.push(o),
                    }
                }
            }
            't' | 'f' | 'n' => {
                for (w, v) in [("true", Value::Bool(true)), ("false", Value::Bool(false)), ("null", Value::Null)] {
                    let wc: Vec<char> = w.chars().collect();
                    if self.c[self.p..].starts_with(&wc) {
                        self.p += wc.len();
                        return Ok(v);
                    }
                }
                Err("unexpected token in JSON".into())
            }
            _ => {
                let s = self.p;
                while self.p < self.c.len() && matches!(self.c[self.p], '0'..='9' | '-' | '+' | '.' | 'e' | 'E') {
                    self.p += 1;
                }
                let t: String = self.c[s..self.p].iter().collect();
                t.parse::<f64>().map(Value::Num).map_err(|_| format!("unexpected token in JSON at {s}"))
            }
        }
    }
}

fn to_precision(x: f64, p: usize) -> String {
    if !x.is_finite() || x == 0.0 {
        return if x == 0.0 { format!("{:.*}", p.saturating_sub(1), 0.0) } else { num_to_str(x) };
    }
    let e = x.abs().log10().floor() as i32;
    if e < -6 || e >= p as i32 {
        let s = format!("{:.*e}", p - 1, x);
        match s.split_once('e') {
            Some((m, ex)) => {
                let ex: i32 = ex.parse().unwrap_or(0);
                format!("{m}e{}{}", if ex < 0 { "-" } else { "+" }, ex.abs())
            }
            None => s,
        }
    } else {
        format!("{:.*}", (p as i32 - 1 - e).max(0) as usize, x)
    }
}

/// Merge sort with a fallible comparator (stable, as engines do now).
fn sort_values(it: &mut Interp, v: Vec<Value>, cmp: &Value) -> Result<Vec<Value>, Value> {
    if v.len() <= 1 {
        return Ok(v);
    }
    let mut right = v;
    let left_part: Vec<Value> = right.drain(..right.len() / 2).collect();
    let left = sort_values(it, left_part, cmp)?;
    let right = sort_values(it, right, cmp)?;
    let mut out = Vec::with_capacity(left.len() + right.len());
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        let (a, b) = (&left[i], &right[j]);
        let gt = match (a, b) {
            (Value::Undef, Value::Undef) => false,
            (Value::Undef, _) => true,
            (_, Value::Undef) => false,
            _ if matches!(cmp, Value::Obj(_)) => it.call(cmp, Value::Undef, vec![a.clone(), b.clone()])?.to_num() > 0.0,
            _ => a.to_str() > b.to_str(),
        };
        if gt {
            out.push(right[j].clone());
            j += 1;
        } else {
            out.push(left[i].clone());
            i += 1;
        }
    }
    out.extend_from_slice(&left[i..]);
    out.extend_from_slice(&right[j..]);
    Ok(out)
}

impl Interp {
    pub(super) fn proto_val(p: &ObjRc) -> Value {
        Value::Obj(p.clone())
    }

    pub(super) fn install_more(&mut self) {
        let g = self.global.clone();

        // ------------------------------------------------------------------
        // RegExp
        let regexp = native(|it, _, a| {
            let (src, mut flags) = match regex_of(&arg(&a, 0)) {
                Some(r) => (r.source.clone(), r.flags()),
                None => (match arg(&a, 0) {
                    Value::Undef => String::new(),
                    v => v.to_str(),
                }, String::new()),
            };
            if let Some(f) = a.get(1).filter(|v| !matches!(v, Value::Undef)) {
                flags = f.to_str();
            }
            match Regex::new(&src, &flags) {
                Ok(r) => Ok(it.make_regexp(r)),
                Err(e) => Err(it.make_error("SyntaxError", &format!("invalid regular expression: {e}"))),
            }
        });
        self.put(&regexp, "__class", Value::str("RegExp"));
        g.declare("RegExp", regexp);
        let rp = Self::proto_val(&self.regexp_proto);
        self.put(&rp, "exec", native(|it, t, a| {
            let Some(re) = regex_of(&t) else { return Err(it.type_error("not a RegExp")) };
            let input = arg(&a, 0).to_str();
            let s = chars(&input);
            let start = if re.global || re.sticky { it.get(&t, "lastIndex").to_num().max(0.0) as usize } else { 0 };
            if start > s.len() {
                it.put(&t, "lastIndex", Value::Num(0.0));
                return Ok(Value::Null);
            }
            match re.exec_at(&s, start) {
                Some(caps) => {
                    if re.global || re.sticky {
                        let end = caps[0].unwrap().1;
                        it.put(&t, "lastIndex", Value::Num(end as f64));
                    }
                    Ok(match_array(&s, &input, &caps, &re, it))
                }
                None => {
                    it.put(&t, "lastIndex", Value::Num(0.0));
                    Ok(Value::Null)
                }
            }
        }));
        self.put(&rp, "test", native(|it, t, a| {
            let exec = it.get(&t, "exec");
            let r = it.call(&exec, t, a)?;
            Ok(Value::Bool(!matches!(r, Value::Null)))
        }));
        self.put(&rp, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));

        // ------------------------------------------------------------------
        // String methods (regex-aware versions replace the basic ones).
        let sp = Self::proto_val(&self.string_proto);
        self.put(&sp, "match", native(|it, t, a| {
            let input = t.to_str();
            let re = match regex_of(&arg(&a, 0)) {
                Some(r) => r,
                None => Rc::new(Regex::new(&arg(&a, 0).to_str(), "").map_err(|e| it.make_error("SyntaxError", &e.to_string()))?),
            };
            let s = chars(&input);
            if !re.global {
                return Ok(match re.exec_at(&s, 0) {
                    Some(c) => match_array(&s, &input, &c, &re, it),
                    None => Value::Null,
                });
            }
            let mut out = Vec::new();
            let mut pos = 0;
            while pos <= s.len() {
                let Some(c) = re.exec_at(&s, pos) else { break };
                let (a0, b0) = c[0].unwrap();
                out.push(Value::str(&sub(&s, a0, b0)));
                pos = if b0 == a0 { b0 + 1 } else { b0 };
            }
            if let Value::Obj(_) = arg(&a, 0) {
                it.put(&arg(&a, 0), "lastIndex", Value::Num(0.0));
            }
            Ok(if out.is_empty() { Value::Null } else { new_arr(out) })
        }));
        self.put(&sp, "search", native(|it, t, a| {
            let re = match regex_of(&arg(&a, 0)) {
                Some(r) => r,
                None => Rc::new(Regex::new(&arg(&a, 0).to_str(), "").map_err(|e| it.make_error("SyntaxError", &e.to_string()))?),
            };
            let s = chars(&t.to_str());
            Ok(Value::Num(re.exec_at(&s, 0).map(|c| c[0].unwrap().0 as f64).unwrap_or(-1.0)))
        }));
        self.put(&sp, "replace", native(|it, t, a| {
            let input = t.to_str();
            let s = chars(&input);
            let rep = arg(&a, 1);
            let is_fn = matches!(&rep, Value::Obj(o) if matches!(o.borrow().kind, Kind::Func(..) | Kind::Native(_)));
            let re0 = regex_of(&arg(&a, 0));
            let replace_one = |it: &mut Interp, caps: &[Option<(usize, usize)>]| -> Result<String, Value> {
                let names: &[(String, usize)] = re0.as_ref().map(|r| r.names.as_slice()).unwrap_or(&[]);
                if is_fn {
                    let mut args: Vec<Value> = caps.iter().map(|g| g.map(|(x, y)| Value::str(&sub(&s, x, y))).unwrap_or(Value::Undef)).collect();
                    args.push(Value::Num(caps[0].unwrap().0 as f64));
                    args.push(Value::str(&input));
                    if let Some(r) = &re0 {
                        if !r.names.is_empty() {
                            args.push(match_groups(&s, caps, r));
                        }
                    }
                    Ok(it.call(&rep, Value::Undef, args)?.to_str())
                } else {
                    Ok(expand(&rep.to_str(), &s, caps, names))
                }
            };
            let mut out = String::new();
            let mut last = 0;
            match regex_of(&arg(&a, 0)) {
                Some(re) => {
                    let mut pos = 0;
                    while pos <= s.len() {
                        let Some(c) = re.exec_at(&s, pos) else { break };
                        let (x, y) = c[0].unwrap();
                        out.push_str(&sub(&s, last, x));
                        out.push_str(&replace_one(it, &c)?);
                        last = y;
                        pos = if y == x { y + 1 } else { y };
                        if !re.global {
                            break;
                        }
                    }
                    if re.global {
                        it.put(&arg(&a, 0), "lastIndex", Value::Num(0.0));
                    }
                }
                None => {
                    let pat = chars(&arg(&a, 0).to_str());
                    if let Some(x) = (0..=s.len().saturating_sub(pat.len())).find(|&i| s[i..].starts_with(&pat)) {
                        let caps = vec![Some((x, x + pat.len()))];
                        out.push_str(&sub(&s, 0, x));
                        out.push_str(&replace_one(it, &caps)?);
                        last = x + pat.len();
                    }
                }
            }
            out.push_str(&sub(&s, last, s.len()));
            Ok(Value::str(&out))
        }));
        self.put(&sp, "split", native(|_, t, a| {
            let input = t.to_str();
            let limit = match arg(&a, 1) {
                Value::Undef => usize::MAX,
                v => v.to_num().max(0.0) as usize,
            };
            let sep = arg(&a, 0);
            let mut parts: Vec<Value> = Vec::new();
            match regex_of(&sep) {
                Some(re) => {
                    let s = chars(&input);
                    if s.is_empty() {
                        if re.exec_at(&s, 0).is_none() {
                            parts.push(Value::str(""));
                        }
                    } else {
                        let mut p = 0;
                        let mut q = 0;
                        while q < s.len() {
                            match re.exec_at(&s, q) {
                                Some(c) => {
                                    let (x, y) = c[0].unwrap();
                                    if x >= s.len() || (y == x && x == p) || y == p {
                                        q = x.max(q) + 1;
                                        if x >= s.len() {
                                            break;
                                        }
                                        continue;
                                    }
                                    parts.push(Value::str(&sub(&s, p, x)));
                                    for g in &c[1..] {
                                        parts.push(g.map(|(u, v)| Value::str(&sub(&s, u, v))).unwrap_or(Value::Undef));
                                    }
                                    p = y;
                                    q = if y == x { y + 1 } else { y };
                                }
                                None => break,
                            }
                        }
                        parts.push(Value::str(&sub(&s, p, s.len())));
                    }
                }
                None => match sep {
                    Value::Undef => parts.push(Value::str(&input)),
                    v => {
                        let sep = v.to_str();
                        if sep.is_empty() {
                            parts = input.chars().map(|c| Value::str(&c.to_string())).collect();
                        } else {
                            parts = input.split(sep.as_str()).map(Value::str).collect();
                        }
                    }
                },
            }
            parts.truncate(limit);
            Ok(new_arr(parts))
        }));
        self.put(&sp, "indexOf", native(|_, t, a| {
            let s = chars(&t.to_str());
            let n = chars(&arg(&a, 0).to_str());
            let from = (arg(&a, 1).to_num().max(0.0) as usize).min(s.len());
            let r = (from..=s.len().saturating_sub(n.len())).find(|&i| i + n.len() <= s.len() && s[i..].starts_with(&n));
            Ok(Value::Num(r.map(|i| i as f64).unwrap_or(-1.0)))
        }));
        self.put(&sp, "localeCompare", native(|_, t, a| {
            let (x, y) = (t.to_str(), arg(&a, 0).to_str());
            Ok(Value::Num(match x.cmp(&y) {
                std::cmp::Ordering::Less => -1.0,
                std::cmp::Ordering::Equal => 0.0,
                std::cmp::Ordering::Greater => 1.0,
            }))
        }));
        self.put(&sp, "valueOf", native(|_, t, _| Ok(Value::str(&t.to_str()))));
        let string_ctor = self.global_value("String");
        self.put(&string_ctor, "fromCharCode", native(|_, _, a| {
            Ok(Value::str(&a.iter().filter_map(|v| char::from_u32(v.to_num() as u32 & 0xFFFF)).collect::<String>()))
        }));

        // ------------------------------------------------------------------
        // Array methods
        let ap = Self::proto_val(&self.array_proto);
        let with_arr = |t: &Value, f: &mut dyn FnMut(&mut Vec<Value>) -> Value| -> Value {
            if let Value::Obj(o) = t {
                if let Kind::Array(a) = &mut o.borrow_mut().kind {
                    return f(a);
                }
            }
            Value::Undef
        };
        self.put(&ap, "unshift", native(move |_, t, a| Ok(with_arr(&t, &mut |arr| {
            for (i, v) in a.iter().enumerate() {
                arr.insert(i, v.clone());
            }
            Value::Num(arr.len() as f64)
        }))));
        self.put(&ap, "splice", native(move |_, t, a| {
            let mut removed = Vec::new();
            with_arr(&t, &mut |arr| {
                let len = arr.len() as f64;
                let s = arg(&a, 0).to_num();
                let s = if s.is_nan() { 0 } else if s < 0.0 { (len + s).max(0.0) as usize } else { (s as usize).min(arr.len()) };
                let n = match a.get(1) {
                    None => arr.len() - s,
                    Some(v) => (v.to_num().max(0.0) as usize).min(arr.len() - s),
                };
                removed = arr.splice(s..s + n, a.iter().skip(2).cloned()).collect();
                Value::Undef
            });
            Ok(new_arr(removed))
        }));
        self.put(&ap, "lastIndexOf", native(move |_, t, a| {
            let x = arg(&a, 0);
            Ok(with_arr(&t, &mut |arr| Value::Num(arr.iter().rposition(|v| strict_eq(v, &x)).map(|i| i as f64).unwrap_or(-1.0))))
        }));
        self.put(&ap, "sort", native(|it, t, a| {
            let items = arr_items(&t).unwrap_or_default();
            let sorted = sort_values(it, items, &arg(&a, 0))?;
            if let Value::Obj(o) = &t {
                if let Kind::Array(arr) = &mut o.borrow_mut().kind {
                    *arr = sorted;
                }
            }
            Ok(t)
        }));
        // Iteration methods: (callback(value, index, array), thisArg).
        fn iterate(it: &mut Interp, t: &Value, a: &[Value], mut each: impl FnMut(&Value, Value, usize) -> Option<Value>) -> Result<Option<Value>, Value> {
            let items = arr_items(t).unwrap_or_default();
            let f = arg(a, 0);
            if !matches!(f, Value::Obj(_)) {
                return Err(it.type_error("callback is not a function"));
            }
            for (i, v) in items.into_iter().enumerate() {
                let r = it.call(&f, arg(a, 1), vec![v.clone(), Value::Num(i as f64), t.clone()])?;
                if let Some(stop) = each(&v, r, i) {
                    return Ok(Some(stop));
                }
            }
            Ok(None)
        }
        self.put(&ap, "forEach", native(|it, t, a| {
            iterate(it, &t, &a, |_, _, _| None)?;
            Ok(Value::Undef)
        }));
        self.put(&ap, "map", native(|it, t, a| {
            let mut out = Vec::new();
            iterate(it, &t, &a, |_, r, _| {
                out.push(r);
                None
            })?;
            Ok(new_arr(out))
        }));
        self.put(&ap, "filter", native(|it, t, a| {
            let mut out = Vec::new();
            iterate(it, &t, &a, |v, r, _| {
                if r.truthy() {
                    out.push(v.clone());
                }
                None
            })?;
            Ok(new_arr(out))
        }));
        self.put(&ap, "some", native(|it, t, a| Ok(Value::Bool(iterate(it, &t, &a, |_, r, _| r.truthy().then_some(Value::Bool(true)))?.is_some()))));
        self.put(&ap, "every", native(|it, t, a| Ok(Value::Bool(iterate(it, &t, &a, |_, r, _| (!r.truthy()).then_some(Value::Bool(false)))?.is_none()))));
        self.put(&ap, "reduce", native(|it, t, a| {
            let items = arr_items(&t).unwrap_or_default();
            let f = arg(&a, 0);
            let mut iter = items.into_iter().enumerate();
            let mut acc = match a.get(1) {
                Some(v) => v.clone(),
                None => match iter.next() {
                    Some((_, v)) => v,
                    None => return Err(it.type_error("reduce of empty array with no initial value")),
                },
            };
            for (i, v) in iter {
                acc = it.call(&f, Value::Undef, vec![acc, v, Value::Num(i as f64), t.clone()])?;
            }
            Ok(acc)
        }));
        let array_ctor = self.global_value("Array");
        self.put(&array_ctor, "isArray", native(|_, _, a| Ok(Value::Bool(arr_items(&arg(&a, 0)).is_some()))));

        // ------------------------------------------------------------------
        // Function.prototype
        let fp = Self::proto_val(&self.function_proto);
        self.put(&fp, "call", native(|it, t, a| {
            let this = arg(&a, 0);
            it.call(&t, this, a.into_iter().skip(1).collect())
        }));
        self.put(&fp, "apply", native(|it, t, a| {
            let this = arg(&a, 0);
            let args = arr_items(&arg(&a, 1)).unwrap_or_default();
            it.call(&t, this, args)
        }));
        self.put(&fp, "bind", native(|_, t, a| {
            let this = arg(&a, 0);
            let pre: Vec<Value> = a.into_iter().skip(1).collect();
            Ok(native(move |it, _, more| {
                let mut args = pre.clone();
                args.extend(more);
                it.call(&t, this.clone(), args)
            }))
        }));

        // ------------------------------------------------------------------
        // Object
        let object_ctor = native(|_, _, a| match arg(&a, 0) {
            o @ Value::Obj(_) => Ok(o),
            _ => Ok(new_obj("Object", Kind::Plain)),
        });
        self.put(&object_ctor, "__class", Value::str("Object"));
        self.put(&object_ctor, "keys", native(|it, _, a| {
            let o = arg(&a, 0);
            if o.is_nullish() {
                return Err(it.type_error("Object.keys called on null or undefined"));
            }
            Ok(new_arr(it.own_keys(&o).iter().map(|k| Value::str(k)).collect()))
        }));
        self.put(&object_ctor, "create", native(|_, _, a| {
            let o = new_obj("Object", Kind::Plain);
            if let (Value::Obj(ob), Value::Obj(p)) = (&o, arg(&a, 0)) {
                ob.borrow_mut().proto = Some(p);
            }
            Ok(o)
        }));
        self.put(&object_ctor, "getPrototypeOf", native(|_, _, a| {
            if let Value::Obj(o) = arg(&a, 0) {
                if let Some(p) = &o.borrow().proto {
                    return Ok(Value::Obj(p.clone()));
                }
            }
            Ok(Value::Null)
        }));
        g.declare("Object", object_ctor);
        let op = Self::proto_val(&self.object_proto);
        self.put(&op, "hasOwnProperty", native(|_, t, a| {
            let k = arg(&a, 0).to_str();
            Ok(Value::Bool(match &t {
                Value::Obj(o) => {
                    let b = o.borrow();
                    b.props.iter().any(|(n, _)| **n == *k) || matches!(&b.kind, Kind::Array(arr) if k.parse::<usize>().map(|i| i < arr.len()).unwrap_or(false))
                }
                _ => false,
            }))
        }));
        self.put(&op, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));
        self.put(&op, "valueOf", native(|_, t, _| Ok(t)));

        // ------------------------------------------------------------------
        // Number and Math
        let np = Self::proto_val(&self.number_proto);
        self.put(&np, "toPrecision", native(|_, t, a| {
            Ok(Value::str(&match arg(&a, 0) {
                Value::Undef => t.to_str(),
                p => to_precision(t.to_num(), (p.to_num() as usize).clamp(1, 21)),
            }))
        }));
        self.put(&np, "valueOf", native(|_, t, _| Ok(Value::Num(t.to_num()))));
        let number_ctor = self.global_value("Number");
        for (k, v) in [
            ("MAX_VALUE", f64::MAX),
            ("MIN_VALUE", 5e-324),
            ("NaN", f64::NAN),
            ("POSITIVE_INFINITY", f64::INFINITY),
            ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ] {
            self.put(&number_ctor, k, Value::Num(v));
        }
        let math = self.global_value("Math");
        let m1 = |f: fn(f64) -> f64| native(move |_, _, a| Ok(Value::Num(f(arg(&a, 0).to_num()))));
        self.put(&math, "asin", m1(f64::asin));
        self.put(&math, "acos", m1(f64::acos));
        self.put(&math, "atan2", native(|_, _, a| Ok(Value::Num(arg(&a, 0).to_num().atan2(arg(&a, 1).to_num())))));
        let seed = Cell::new((date::now_ms() as u64) ^ 0x9E37_79B9_7F4A_7C15);
        self.put(&math, "random", native(move |_, _, _| {
            // xorshift64*
            let mut x = seed.get();
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            seed.set(x);
            Ok(Value::Num((x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64))
        }));
        for (k, v) in [("LN2", std::f64::consts::LN_2), ("LN10", std::f64::consts::LN_10), ("SQRT2", std::f64::consts::SQRT_2), ("LOG10E", std::f64::consts::LOG10_E)] {
            self.put(&math, k, Value::Num(v));
        }

        // ------------------------------------------------------------------
        // Errors
        for name in ["Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError"] {
            let n = name.to_string();
            let ctor = native(move |it, _, a| {
                let e = new_obj("Error", Kind::Plain);
                it.put(&e, "name", Value::str(&n));
                it.put(&e, "message", match arg(&a, 0) {
                    Value::Undef => Value::str(""),
                    v => Value::str(&v.to_str()),
                });
                Ok(e)
            });
            self.put(&ctor, "__class", Value::str("Error"));
            g.declare(name, ctor);
        }

        // ------------------------------------------------------------------
        // JSON
        let json = new_obj("JSON", Kind::Plain);
        self.put(&json, "stringify", native(|it, _, a| {
            let mut space = arg(&a, 2);
            if let Value::Obj(o) = &space {
                let boxed = if let Kind::Boxed(x) = &o.borrow().kind { Some(x.clone()) } else { None };
                if let Some(x) = boxed {
                    space = x;
                }
            }
            let indent = match space {
                Value::Num(n) => " ".repeat((n.max(0.0) as usize).min(10)),
                Value::Str(s) => s.chars().take(10).collect(),
                _ => String::new(),
            };
            let rep = arg(&a, 1);
            let (replacer, allow) = if rep.is_callable() {
                (Some(rep), None)
            } else if matches!(&rep, Value::Obj(o) if matches!(o.borrow().kind, Kind::Array(_))) {
                let mut names: Vec<String> = Vec::new();
                for x in it.collect(&rep)? {
                    let n = match &x {
                        Value::Str(s) => Some(s.to_string()),
                        Value::Num(_) => Some(x.to_str()),
                        Value::Obj(o) if matches!(o.borrow().kind, Kind::Boxed(Value::Str(_) | Value::Num(_))) => Some(it.to_prim_hint(&x, "string")?.to_str()),
                        _ => None,
                    };
                    if let Some(n) = n {
                        if !names.contains(&n) {
                            names.push(n);
                        }
                    }
                }
                (None, Some(names))
            } else {
                (None, None)
            };
            let mut out = JsonOut { indent, replacer, allow, stack: Vec::new() };
            let holder = new_obj("Object", Kind::Plain);
            let v = arg(&a, 0);
            it.put(&holder, "", v.clone());
            Ok(json_prop(it, &mut out, &holder, "", v, "")?.map(|s| Value::str(&s)).unwrap_or(Value::Undef))
        }));
        self.put(&json, "parse", native(|it, _, a| {
            let text = chars(&arg(&a, 0).to_str());
            let mut p = JsonParser { c: &text, p: 0 };
            let v = p.value(it, 0).map_err(|e| it.make_error("SyntaxError", &e.to_string()))?;
            p.ws();
            if p.p != text.len() {
                return Err(it.make_error("SyntaxError", "unexpected data after JSON"));
            }
            let reviver = arg(&a, 1);
            if reviver.is_callable() {
                let root = new_obj("Object", Kind::Plain);
                it.put(&root, "", v);
                return json_revive(it, &reviver, &root, "");
            }
            Ok(v)
        }));
        g.declare("JSON", json);

        // ------------------------------------------------------------------
        // Date
        let date_ctor = native(|_, this, a| {
            if matches!(this, Value::Undef) {
                // Called as a function.
                return Ok(Value::str(&date::to_string(date::now_ms())));
            }
            let t = match a.len() {
                0 => date::now_ms(),
                1 => match &a[0] {
                    Value::Str(s) => date::parse(s),
                    v => date_of(v).unwrap_or_else(|| v.to_num()),
                },
                _ => {
                    let n = |i: usize, d: f64| a.get(i).map(|v| v.to_num()).unwrap_or(d);
                    let mut y = n(0, f64::NAN);
                    if (0.0..=99.0).contains(&y) {
                        y += 1900.0;
                    }
                    date::make_local(y, n(1, 0.0), n(2, 1.0), n(3, 0.0), n(4, 0.0), n(5, 0.0), n(6, 0.0))
                }
            };
            let t = if t.is_finite() { t.trunc() } else { f64::NAN };
            Ok(make_date(t))
        });
        self.put(&date_ctor, "__class", Value::str("Date"));
        self.put(&date_ctor, "now", native(|_, _, _| Ok(Value::Num(date::now_ms()))));
        self.put(&date_ctor, "parse", native(|_, _, a| Ok(Value::Num(date::parse(&arg(&a, 0).to_str())))));
        self.put(&date_ctor, "UTC", native(|_, _, a| {
            let n = |i: usize, d: f64| a.get(i).map(|v| v.to_num()).unwrap_or(d);
            let mut y = n(0, f64::NAN);
            if (0.0..=99.0).contains(&y) {
                y += 1900.0;
            }
            Ok(Value::Num(date::make(y, n(1, 0.0), n(2, 1.0), n(3, 0.0), n(4, 0.0), n(5, 0.0), n(6, 0.0))))
        }));
        g.declare("Date", date_ctor);
        let dp = Self::proto_val(&self.date_proto);
        type Getter = fn(&date::Parts) -> i64;
        let getters: [(&str, Getter); 9] = [
            ("FullYear", |p| p.year),
            ("Month", |p| p.month),
            ("Date", |p| p.day),
            ("Day", |p| p.wday),
            ("Hours", |p| p.hour),
            ("Minutes", |p| p.min),
            ("Seconds", |p| p.sec),
            ("Milliseconds", |p| p.ms),
            ("Year", |p| p.year - 1900),
        ];
        for (name, f) in getters {
            for prefix in ["get", "getUTC"] {
                if prefix == "getUTC" && name == "Year" {
                    continue;
                }
                let utc = prefix == "getUTC";
                self.put(&dp, &format!("{prefix}{name}"), native(move |_, t, _| {
                    let p = date_of(&t).and_then(|t| if utc { date::parts(t) } else { date::local_parts(t) });
                    Ok(Value::Num(p.map(|p| f(&p) as f64).unwrap_or(f64::NAN)))
                }));
            }
        }
        self.put(&dp, "getTime", native(|_, t, _| Ok(Value::Num(date_of(&t).unwrap_or(f64::NAN)))));
        self.put(&dp, "valueOf", native(|_, t, _| Ok(Value::Num(date_of(&t).unwrap_or(f64::NAN)))));
        self.put(&dp, "getTimezoneOffset", native(|_, t, _| Ok(Value::Num(-date::local_offset(date_of(&t).unwrap_or(f64::NAN)) / 60_000.0))));
        self.put(&dp, "setTime", native(|_, t, a| Ok(set_date(&t, arg(&a, 0).to_num()))));
        // Setters: which broken-down field the first argument sets.
        let setters: [(&str, usize); 7] = [("FullYear", 0), ("Month", 1), ("Date", 2), ("Hours", 3), ("Minutes", 4), ("Seconds", 5), ("Milliseconds", 6)];
        for (name, first) in setters {
            for prefix in ["set", "setUTC"] {
                let utc = prefix == "setUTC";
                self.put(&dp, &format!("{prefix}{name}"), native(move |_, t, a| {
                    let cur = date_of(&t).unwrap_or(f64::NAN);
                    let base = if cur.is_nan() && first == 0 { 0.0 } else { cur };
                    let Some(p) = (if utc { date::parts(base) } else { date::local_parts(base) }) else { return Ok(set_date(&t, f64::NAN)) };
                    let mut f = [p.year as f64, p.month as f64, p.day as f64, p.hour as f64, p.min as f64, p.sec as f64, p.ms as f64];
                    let max_args = match first {
                        0 => 3,
                        1 => 2,
                        2 => 1,
                        3 => 4,
                        4 => 3,
                        5 => 2,
                        _ => 1,
                    };
                    for (k, v) in a.iter().take(max_args).enumerate() {
                        f[first + k] = v.to_num();
                    }
                    Ok(set_date(&t, if utc { date::make(f[0], f[1], f[2], f[3], f[4], f[5], f[6]) } else { date::make_local(f[0], f[1], f[2], f[3], f[4], f[5], f[6]) }))
                }));
            }
        }
        self.put(&dp, "setYear", native(|it, t, a| {
            let mut y = arg(&a, 0).to_num();
            if (0.0..=99.0).contains(&y) {
                y += 1900.0;
            }
            let f = it.get(&t, "setFullYear");
            it.call(&f, t, vec![Value::Num(y)])
        }));
        type Fmt = fn(f64) -> String;
        let fmts: [(&str, Fmt); 9] = [
            ("toString", date::to_string),
            ("toDateString", date::to_date_string),
            ("toTimeString", date::to_time_string),
            ("toUTCString", date::to_utc_string),
            ("toGMTString", date::to_utc_string),
            ("toLocaleString", date::to_string),
            ("toLocaleDateString", date::to_date_string),
            ("toLocaleTimeString", date::to_time_string),
            ("toISOString", |t| date::to_iso(t).unwrap_or_else(|| "Invalid Date".into())),
        ];
        for (name, f) in fmts {
            self.put(&dp, name, native(move |_, t, _| Ok(Value::str(&f(date_of(&t).unwrap_or(f64::NAN))))));
        }
        self.put(&dp, "toJSON", native(|_, t, _| Ok(date::to_iso(date_of(&t).unwrap_or(f64::NAN)).map(|s| Value::str(&s)).unwrap_or(Value::Null))));
    }

    fn global_value(&self, name: &str) -> Value {
        self.global.lookup(name).unwrap_or(Value::Undef)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Interp;
    use super::super::Value;

    fn run(src: &str) -> String {
        let mut it = Interp::new();
        it.eval(src, Value::Undef).map(|v| v.to_str()).unwrap_or_else(|e| format!("ERR {e}"))
    }

    #[test]
    fn regexes() {
        assert_eq!(run("/^\\d{5}(-\\d{4})?$/.test('12345-6789')"), "true");
        assert_eq!(run("'a1b22c333'.replace(/\\d+/g, '#')"), "a#b#c#");
        assert_eq!(run("'John Smith'.replace(/(\\w+)\\s(\\w+)/, '$2, $1')"), "Smith, John");
        assert_eq!(run("'x-1 y-22'.replace(/(\\d+)/g, function(m, d) { return d * 2; })"), "x-2 y-44");
        assert_eq!(run("'a, b,c'.split(/\\s*,\\s*/).join('|')"), "a|b|c");
        assert_eq!(run("'2026-12-14'.match(/(\\d+)-(\\d+)-(\\d+)/)[2]"), "12");
        assert_eq!(run("'aXbXc'.match(/x/gi).length"), "2");
        assert_eq!(run("var r = /o/g, n = 0; while (r.exec('foo boo')) n++; n"), "4");
        assert_eq!(run("'hello'.search(/l+/)"), "2");
        assert_eq!(run("new RegExp('a+', 'g').source + RegExp('b').test('abc')"), "a+true");
        assert_eq!(run("var a = 4 / 2 / 1; a"), "2");
        assert_eq!(run("String(/a\\/b/i)"), "/a\\/b/i");
    }

    #[test]
    fn dates() {
        assert_eq!(run("new Date(2026, 11, 14, 10, 30).getDay()"), "1");
        assert_eq!(run("var d = new Date(2026, 0, 31); d.setMonth(1); d.getMonth() + '/' + d.getDate()"), "2/3");
        assert_eq!(run("new Date(Date.UTC(2000, 1, 29)).toISOString()"), "2000-02-29T00:00:00.000Z");
        assert_eq!(run("(new Date(2026, 0, 2) - new Date(2026, 0, 1)) / 86400000"), "1");
        assert_eq!(run("new Date('Dec 14, 2026').getFullYear()"), "2026");
        assert_eq!(run("isNaN(new Date('garbage'))"), "true");
        assert_eq!(run("typeof Date()"), "string");
    }

    #[test]
    fn prototypes_and_builtins() {
        assert_eq!(run("function P(x) { this.x = x; } P.prototype.dbl = function() { return this.x * 2; }; var p = new P(21); p.dbl() + ' ' + (p instanceof P)"), "42 true");
        assert_eq!(run("[3, 1, 2].sort().join()"), "1,2,3");
        assert_eq!(run("[10, 9, 1].sort(function(a, b) { return a - b; }).join()"), "1,9,10");
        assert_eq!(run("[1, 2, 3].map(function(x) { return x * x; }).filter(function(x) { return x > 1; }).reduce(function(a, b) { return a + b; }, 0)"), "13");
        assert_eq!(run("var a = [1, 2, 3, 4]; a.splice(1, 2, 'x'); a.join()"), "1,x,4");
        assert_eq!(run("Math.max.apply(null, [1, 7, 3])"), "7");
        assert_eq!(run("function f(a, b) { return this.k + a + b; } f.call({k: 1}, 2, 3) + f.bind({k: 10}, 1)(1)"), "18");
        assert_eq!(run("JSON.stringify({a: [1, 'x', null], b: {c: true}})"), "{\"a\":[1,\"x\",null],\"b\":{\"c\":true}}");
        assert_eq!(run("JSON.parse('{\"n\": [1, 2.5, {\"s\": \"\\\\u0041\"}]}').n[2].s"), "A");
        assert_eq!(run("Object.keys({a: 1, b: 2}).join()"), "a,b");
        assert_eq!(run("(123.456).toPrecision(4) + ' ' + (0.00001234).toPrecision(2)"), "123.5 0.000012");
        assert_eq!(run("String.fromCharCode(72, 105)"), "Hi");
        assert_eq!(run("try { throw new TypeError('bad'); } catch (e) { e.name + ':' + e.message + ':' + String(e); }"), "undefined");
        assert_eq!(run("var r; try { throw new TypeError('bad'); } catch (e) { r = String(e); } r"), "TypeError: bad");
        assert_eq!(run("({}).hasOwnProperty('x') || {x: 1}.hasOwnProperty('x')"), "true");
    }
}
