//! Core built-ins: Math, global functions, String / Number / Array
//! prototypes, console.

use super::*;

impl Interp {
    pub(super) fn install_builtins(&mut self) {
        let g = self.global.clone();
        let math = new_obj("Math", Kind::Plain);
        let m1 = |f: fn(f64) -> f64| native(move |_, _, a| Ok(Value::Num(f(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN)))));
        for (n, f) in [
            ("abs", f64::abs as fn(f64) -> f64),
            ("floor", f64::floor),
            ("ceil", f64::ceil),
            ("sqrt", f64::sqrt),
            ("sin", f64::sin),
            ("cos", f64::cos),
            ("tan", f64::tan),
            ("atan", f64::atan),
            ("exp", f64::exp),
            ("log", f64::ln),
        ] {
            self.put(&math, n, m1(f));
        }
        self.put(&math, "round", native(|_, _, a| Ok(Value::Num((a.first().map(|v| v.to_num()).unwrap_or(f64::NAN) + 0.5).floor()))));
        self.put(&math, "pow", native(|_, _, a| Ok(Value::Num(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN).powf(a.get(1).map(|v| v.to_num()).unwrap_or(f64::NAN))))));
        self.put(&math, "min", native(|_, _, a| Ok(Value::Num(a.iter().map(|v| v.to_num()).fold(f64::INFINITY, f64::min)))));
        self.put(&math, "max", native(|_, _, a| Ok(Value::Num(a.iter().map(|v| v.to_num()).fold(f64::NEG_INFINITY, f64::max)))));
        self.put(&math, "PI", Value::Num(std::f64::consts::PI));
        self.put(&math, "E", Value::Num(std::f64::consts::E));
        g.declare("Math", math);
        g.declare("NaN", Value::Num(f64::NAN));
        g.declare("Infinity", Value::Num(f64::INFINITY));
        g.declare("isNaN", native(|_, _, a| Ok(Value::Bool(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN).is_nan()))));
        g.declare("isFinite", native(|_, _, a| Ok(Value::Bool(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN).is_finite()))));
        g.declare(
            "parseFloat",
            native(|_, _, a| {
                let s = a.first().map(|v| v.to_str()).unwrap_or_default();
                let t = s.trim_start();
                let end = t
                    .char_indices()
                    .take_while(|&(i, c)| c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0) || c == 'e' || c == 'E')
                    .map(|(i, c)| i + c.len_utf8())
                    .last()
                    .unwrap_or(0);
                let mut e = end;
                while e > 0 {
                    if let Ok(v) = t[..e].parse::<f64>() {
                        return Ok(Value::Num(v));
                    }
                    e -= 1;
                }
                Ok(Value::Num(f64::NAN))
            }),
        );
        g.declare(
            "parseInt",
            native(|_, _, a| {
                let s = a.first().map(|v| v.to_str()).unwrap_or_default();
                let radix = a.get(1).map(|v| v.to_num() as u32).filter(|r| (2..=36).contains(r)).unwrap_or(10);
                let t = s.trim();
                let (neg, t) = match t.strip_prefix('-') {
                    Some(r) => (true, r),
                    None => (false, t.strip_prefix('+').unwrap_or(t)),
                };
                let (radix, t) = if radix == 10 || radix == 16 {
                    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                        Some(r) => (16, r),
                        None => (radix, t),
                    }
                } else {
                    (radix, t)
                };
                let digits: String = t.chars().take_while(|c| c.is_digit(radix)).collect();
                if digits.is_empty() {
                    return Ok(Value::Num(f64::NAN));
                }
                let v = i64::from_str_radix(&digits, radix).map(|v| v as f64).unwrap_or(f64::NAN);
                Ok(Value::Num(if neg { -v } else { v }))
            }),
        );
        g.declare("String", native(|_, _, a| Ok(Value::str(&a.first().map(|v| v.to_str()).unwrap_or_default()))));
        g.declare("Number", native(|_, _, a| Ok(Value::Num(a.first().map(|v| v.to_num()).unwrap_or(0.0)))));
        g.declare("Boolean", native(|_, _, a| Ok(Value::Bool(a.first().map(|v| v.truthy()).unwrap_or(false)))));
        let array_ctor = native(|_, _, a| {
            if a.len() == 1 {
                if let Value::Num(n) = a[0] {
                    return Ok(new_obj("Array", Kind::Array(vec![Value::Undef; (n.max(0.0) as usize).min(1 << 20)])));
                }
            }
            Ok(new_obj("Array", Kind::Array(a)))
        });
        self.put(&array_ctor, "__class", Value::str("Array"));
        g.declare("Array", array_ctor);
        g.declare("Object", native(|_, _, _| Ok(new_obj("Object", Kind::Plain))));
        g.declare("Error", native(|it, _, a| {
            let e = new_obj("Error", Kind::Plain);
            it.put(&e, "message", a.first().cloned().unwrap_or(Value::str("")));
            Ok(e)
        }));

        // String.prototype
        let sp = Value::Obj(self.string_proto.clone());
        let s_of = |this: &Value| this.to_str();
        self.put(&sp, "charAt", native(move |_, t, a| {
            let i = a.first().map(|v| v.to_num()).unwrap_or(0.0) as usize;
            Ok(Value::str(&s_of(&t).chars().nth(i).map(|c| c.to_string()).unwrap_or_default()))
        }));
        self.put(&sp, "charCodeAt", native(|_, t, a| {
            let i = a.first().map(|v| v.to_num()).unwrap_or(0.0) as usize;
            Ok(Value::Num(t.to_str().chars().nth(i).map(|c| c as u32 as f64).unwrap_or(f64::NAN)))
        }));
        self.put(&sp, "indexOf", native(|_, t, a| {
            let s = t.to_str();
            let n = a.first().map(|v| v.to_str()).unwrap_or_default();
            Ok(Value::Num(s.find(&n).map(|b| s[..b].chars().count() as f64).unwrap_or(-1.0)))
        }));
        self.put(&sp, "lastIndexOf", native(|_, t, a| {
            let s = t.to_str();
            let n = a.first().map(|v| v.to_str()).unwrap_or_default();
            Ok(Value::Num(s.rfind(&n).map(|b| s[..b].chars().count() as f64).unwrap_or(-1.0)))
        }));
        fn slice_idx(len: usize, v: Option<&Value>, def: usize) -> usize {
            match v {
                None | Some(Value::Undef) => def,
                Some(v) => {
                    let n = v.to_num();
                    if n.is_nan() {
                        0
                    } else if n < 0.0 {
                        (len as f64 + n).max(0.0) as usize
                    } else {
                        (n as usize).min(len)
                    }
                }
            }
        }
        self.put(&sp, "slice", native(|_, t, a| {
            let c: Vec<char> = t.to_str().chars().collect();
            let s = slice_idx(c.len(), a.first(), 0);
            let e = slice_idx(c.len(), a.get(1), c.len());
            Ok(Value::str(&c[s.min(e)..e].iter().collect::<String>()))
        }));
        self.put(&sp, "substring", native(|_, t, a| {
            let c: Vec<char> = t.to_str().chars().collect();
            let clamp = |v: Option<&Value>, d: usize| match v {
                None | Some(Value::Undef) => d,
                Some(v) => (v.to_num().max(0.0) as usize).min(c.len()),
            };
            let (mut s, mut e) = (clamp(a.first(), 0), clamp(a.get(1), c.len()));
            if s > e {
                std::mem::swap(&mut s, &mut e);
            }
            Ok(Value::str(&c[s..e].iter().collect::<String>()))
        }));
        self.put(&sp, "substr", native(|_, t, a| {
            let c: Vec<char> = t.to_str().chars().collect();
            let s = slice_idx(c.len(), a.first(), 0);
            let n = a.get(1).map(|v| v.to_num().max(0.0) as usize).unwrap_or(c.len());
            let e = (s + n).min(c.len());
            Ok(Value::str(&c[s..e].iter().collect::<String>()))
        }));
        self.put(&sp, "toUpperCase", native(|_, t, _| Ok(Value::str(&t.to_str().to_uppercase()))));
        self.put(&sp, "toLowerCase", native(|_, t, _| Ok(Value::str(&t.to_str().to_lowercase()))));
        self.put(&sp, "trim", native(|_, t, _| Ok(Value::str(t.to_str().trim()))));
        self.put(&sp, "split", native(|_, t, a| {
            let s = t.to_str();
            let parts: Vec<Value> = match a.first() {
                None | Some(Value::Undef) => vec![Value::str(&s)],
                Some(sep) => {
                    let sep = sep.to_str();
                    if sep.is_empty() {
                        s.chars().map(|c| Value::str(&c.to_string())).collect()
                    } else {
                        s.split(sep.as_str()).map(Value::str).collect()
                    }
                }
            };
            Ok(new_obj("Array", Kind::Array(parts)))
        }));
        self.put(&sp, "replace", native(|it, t, a| {
            let s = t.to_str();
            let pat = a.first().map(|v| v.to_str()).unwrap_or_default();
            let Some(pos) = s.find(&pat) else { return Ok(Value::str(&s)) };
            let rep = match a.get(1) {
                Some(f @ Value::Obj(_)) => it.call(f, Value::Undef, vec![Value::str(&pat)])?.to_str(),
                Some(v) => v.to_str(),
                None => "undefined".into(),
            };
            Ok(Value::str(&format!("{}{}{}", &s[..pos], rep, &s[pos + pat.len()..])))
        }));
        self.put(&sp, "concat", native(|_, t, a| Ok(Value::str(&(t.to_str() + &a.iter().map(|v| v.to_str()).collect::<String>())))));
        self.put(&sp, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));

        // Number.prototype
        let np = Value::Obj(self.number_proto.clone());
        self.put(&np, "toFixed", native(|_, t, a| {
            let d = a.first().map(|v| v.to_num().clamp(0.0, 20.0) as usize).unwrap_or(0);
            Ok(Value::str(&format!("{:.*}", d, t.to_num())))
        }));
        self.put(&np, "toString", native(|_, t, a| {
            let r = a.first().map(|v| v.to_num() as u32).unwrap_or(10);
            if r == 10 || !(2..=36).contains(&r) {
                return Ok(Value::str(&t.to_str()));
            }
            let mut n = t.to_num().trunc() as i64;
            let neg = n < 0;
            n = n.abs();
            let mut s = Vec::new();
            loop {
                s.push(std::char::from_digit((n % r as i64) as u32, r).unwrap());
                n /= r as i64;
                if n == 0 {
                    break;
                }
            }
            if neg {
                s.push('-');
            }
            Ok(Value::str(&s.iter().rev().collect::<String>()))
        }));

        // Array.prototype
        let ap = Value::Obj(self.array_proto.clone());
        let with_arr = |t: &Value, f: &mut dyn FnMut(&mut Vec<Value>) -> Value| -> Value {
            if let Value::Obj(o) = t {
                if let Kind::Array(a) = &mut o.borrow_mut().kind {
                    return f(a);
                }
            }
            Value::Undef
        };
        self.put(&ap, "push", native(move |_, t, a| Ok(with_arr(&t, &mut |arr| {
            arr.extend(a.iter().cloned());
            Value::Num(arr.len() as f64)
        }))));
        self.put(&ap, "pop", native(move |_, t, _| Ok(with_arr(&t, &mut |arr| arr.pop().unwrap_or(Value::Undef)))));
        self.put(&ap, "shift", native(move |_, t, _| Ok(with_arr(&t, &mut |arr| if arr.is_empty() { Value::Undef } else { arr.remove(0) }))));
        self.put(&ap, "join", native(move |_, t, a| {
            let sep = a.first().filter(|v| !matches!(v, Value::Undef)).map(|v| v.to_str()).unwrap_or_else(|| ",".into());
            Ok(with_arr(&t, &mut |arr| Value::str(&arr.iter().map(|v| if matches!(v, Value::Undef | Value::Null) { String::new() } else { v.to_str() }).collect::<Vec<_>>().join(&sep))))
        }));
        self.put(&ap, "indexOf", native(move |_, t, a| {
            let x = a.first().cloned().unwrap_or(Value::Undef);
            Ok(with_arr(&t, &mut |arr| Value::Num(arr.iter().position(|v| strict_eq(v, &x)).map(|i| i as f64).unwrap_or(-1.0))))
        }));
        self.put(&ap, "slice", native(move |_, t, a| {
            let mut out = Vec::new();
            with_arr(&t, &mut |arr| {
                let s = slice_idx(arr.len(), a.first(), 0);
                let e = slice_idx(arr.len(), a.get(1), arr.len());
                out = arr[s.min(e)..e].to_vec();
                Value::Undef
            });
            Ok(new_obj("Array", Kind::Array(out)))
        }));
        self.put(&ap, "concat", native(move |_, t, a| {
            let mut out = Vec::new();
            with_arr(&t, &mut |arr| {
                out = arr.clone();
                Value::Undef
            });
            for v in a {
                let mut added = false;
                if let Value::Obj(o) = &v {
                    if let Kind::Array(x) = &o.borrow().kind {
                        out.extend(x.iter().cloned());
                        added = true;
                    }
                }
                if !added {
                    out.push(v);
                }
            }
            Ok(new_obj("Array", Kind::Array(out)))
        }));
        self.put(&ap, "reverse", native(move |_, t, _| {
            with_arr(&t, &mut |arr| {
                arr.reverse();
                Value::Undef
            });
            Ok(t)
        }));
        self.put(&ap, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));

        let console = new_obj("console", Kind::Plain);
        self.put(&console, "println", native(|it, _, a| {
            it.output.push(a.iter().map(|v| v.to_str()).collect::<Vec<_>>().join(" "));
            Ok(Value::Undef)
        }));
        self.put(&console, "log", native(|it, _, a| {
            it.output.push(a.iter().map(|v| v.to_str()).collect::<Vec<_>>().join(" "));
            Ok(Value::Undef)
        }));
        g.declare("console", console);
        self.install_more();
    }

}
