//! ES2015+ built-ins: Symbol, Map/Set/WeakMap/WeakSet, Promise, generator
//! prototypes, iterators, the newer Array/String/Number/Math/Object
//! methods, Reflect, globalThis, eval, timers and boxed primitives.

use super::exec::Resume;
use super::*;
use std::cell::Cell;

fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or(Value::Undef)
}

fn arr_items(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Obj(o) => match &o.borrow().kind {
            Kind::Array(a) => Some(a.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn rel_index(v: &Value, len: usize, default: usize) -> usize {
    match v {
        Value::Undef => default,
        v => {
            let n = v.to_num();
            if n.is_nan() {
                0
            } else if n < 0.0 {
                (len as f64 + n.trunc()).max(0.0) as usize
            } else {
                (n.trunc() as usize).min(len)
            }
        }
    }
}

/// An iterator object over a precomputed list (or a live array).
fn list_iterator(it: &mut Interp, src: Rc<dyn Fn(&mut Interp, usize) -> Option<Value>>) -> Value {
    let pos = Rc::new(Cell::new(0usize));
    let o = new_obj("Iterator", Kind::Plain);
    let next = native(move |it, _, _| {
        let i = pos.get();
        match src(it, i) {
            Some(v) => {
                pos.set(i + 1);
                Ok(it.iter_result(v, false))
            }
            None => {
                pos.set(usize::MAX / 2);
                Ok(it.iter_result(Value::Undef, true))
            }
        }
    });
    it.put(&o, "next", next);
    let me = o.clone();
    it.put(&o, &format!("{SYM}iterator"), native(move |_, _, _| Ok(me.clone())));
    o
}

fn map_data<R>(v: &Value, f: impl FnOnce(&mut MapData) -> R) -> Option<R> {
    if let Value::Obj(o) = v {
        if let Kind::Map(d) | Kind::Set(d) = &mut o.borrow_mut().kind {
            return Some(f(d));
        }
    }
    None
}

impl Interp {
    fn ctor(&mut self, name: &str, proto: &ObjRc, f: Value) -> Value {
        if let Value::Obj(o) = &f {
            let mut b = o.borrow_mut();
            b.props.push((Rc::from("prototype"), Value::Obj(proto.clone())));
            b.props.push((Rc::from("name"), Value::str(name)));
        }
        proto.borrow_mut().props.push((Rc::from("\u{0}constructor"), f.clone()));
        proto.borrow_mut().set_own("constructor", f.clone());
        self.global.declare(name, f.clone());
        f
    }

    fn builtin(&mut self, key: &str, f: Value) -> Value {
        self.global.declare(&format!("\u{0}builtin:{key}"), f.clone());
        f
    }

    /// Makes the Array.prototype methods generic: called on an array-like
    /// (`Array.prototype.slice.call(arguments)`, a string, a host list),
    /// they work on a copy, and the mutating ones write the copy back.
    fn generic_array_methods(&mut self) {
        const MUTATING: [&str; 9] = ["push", "pop", "shift", "unshift", "splice", "sort", "reverse", "fill", "copyWithin"];
        let methods: Vec<(Rc<str>, Value)> = self.array_proto.borrow().props.iter().filter(|(k, v)| !k.starts_with('\u{0}') && &**k != "constructor" && v.is_callable()).cloned().collect();
        for (name, f) in methods {
            let mutating = MUTATING.contains(&&*name);
            let n = name.clone();
            let wrapped = native(move |it, this, a| {
                if matches!(&this, Value::Obj(o) if matches!(o.borrow().kind, Kind::Array(_))) {
                    return it.call(&f, this, a);
                }
                if this.is_nullish() {
                    return Err(it.type_error(&format!("Array.prototype.{n} called on null or undefined")));
                }
                let len = it.get_r(&this, "length")?.to_num();
                let len = if len.is_nan() || len <= 0.0 { 0 } else { len.min((1u64 << 24) as f64) as usize };
                let mut items = Vec::with_capacity(len);
                for i in 0..len {
                    items.push(it.get_r(&this, &i.to_string())?);
                }
                let tmp = new_array(items);
                let r = it.call(&f, tmp.clone(), a)?;
                if mutating {
                    if let Value::Obj(o) = &this {
                        let out = arr_items(&tmp).unwrap_or_default();
                        for (i, v) in out.iter().enumerate() {
                            it.put_r(&this, &i.to_string(), v.clone())?;
                        }
                        {
                            let mut b = o.borrow_mut();
                            for i in out.len()..len {
                                let k = i.to_string();
                                b.props.retain(|(n, _)| **n != *k);
                            }
                        }
                        it.put_r(&this, "length", Value::Num(out.len() as f64))?;
                    }
                }
                if let (Value::Obj(x), Value::Obj(y)) = (&r, &tmp) {
                    if Rc::ptr_eq(x, y) {
                        return Ok(this);
                    }
                }
                Ok(r)
            });
            self.array_proto.borrow_mut().force_own(&name, wrapped);
        }
    }

    pub(super) fn install_es6(&mut self) {
        let g = self.global.clone();
        let it_key = format!("{SYM}iterator");

        // --------------------------------------------------------------
        // Symbol
        let counter = Rc::new(Cell::new(0u64));
        let symbol = native(move |_, this, a| {
            if matches!(this, Value::Obj(_)) && false {
                unreachable!();
            }
            let n = counter.get() + 1;
            counter.set(n);
            Ok(match arg(&a, 0) {
                Value::Undef => Value::str(&format!("{SYM}{n}")),
                v => Value::str(&format!("{SYM}{n}:{}", v.to_str())),
            })
        });
        for w in ["iterator", "asyncIterator", "hasInstance", "toPrimitive", "toStringTag", "species", "isConcatSpreadable", "match", "replace", "search", "split", "unscopables"] {
            self.put(&symbol, w, sym(w));
        }
        let registry: Rc<RefCell<HashMap<String, Value>>> = Rc::new(RefCell::new(HashMap::new()));
        let r1 = registry.clone();
        self.put(&symbol, "for", native(move |_, _, a| {
            let k = arg(&a, 0).to_str();
            let mut r = r1.borrow_mut();
            let n = r.len();
            Ok(r.entry(k.clone()).or_insert_with(|| Value::str(&format!("{SYM}for{n}:{k}"))).clone())
        }));
        self.put(&symbol, "keyFor", native(move |_, _, a| {
            let s = arg(&a, 0);
            Ok(registry.borrow().iter().find(|(_, v)| strict_eq(v, &s)).map(|(k, _)| Value::str(k)).unwrap_or(Value::Undef))
        }));
        g.declare("Symbol", symbol);

        // --------------------------------------------------------------
        // Prototype links for the built-in constructors.
        for (name, proto) in [
            ("Array", self.array_proto.clone()),
            ("String", self.string_proto.clone()),
            ("Number", self.number_proto.clone()),
            ("Boolean", self.boolean_proto.clone()),
            ("RegExp", self.regexp_proto.clone()),
            ("Date", self.date_proto.clone()),
            ("Object", self.object_proto.clone()),
            ("Error", self.error_proto.clone()),
        ] {
            let c = self.global_get(name);
            if let Value::Obj(o) = &c {
                o.borrow_mut().set_own("prototype", Value::Obj(proto.clone()));
            }
            proto.borrow_mut().props.push((Rc::from("\u{0}constructor"), c.clone()));
            proto.borrow_mut().set_own("constructor", c);
        }
        // Function
        let fp = Self::proto_val(&self.function_proto);
        let function_ctor = native(|it, _, a| {
            // new Function(args..., body)
            let n = a.len();
            let params: Vec<String> = a.iter().take(n.saturating_sub(1)).map(|v| v.to_str()).collect();
            let body = a.last().map(|v| v.to_str()).unwrap_or_default();
            it.eval_nested(&format!("(function anonymous({}) {{\n{}\n}})", params.join(","), body))
        });
        let fproto = self.function_proto.clone();
        self.ctor("Function", &fproto, function_ctor);
        self.put(&fp, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));
        self.put(&fp, &format!("{SYM}hasInstance"), Value::Undef);
        // Error subclasses get their own prototypes chained to Error.prototype.
        let eproto = self.error_proto.clone();
        eproto.borrow_mut().set_own("name", Value::str("Error"));
        eproto.borrow_mut().set_own("message", Value::str(""));
        self.put(&Value::Obj(eproto.clone()), "toString", native(|it, t, _| {
            let name = it.get(&t, "name").to_str();
            let msg = it.get(&t, "message").to_str();
            Ok(Value::str(&if msg.is_empty() { name } else if name.is_empty() { msg } else { format!("{name}: {msg}") }))
        }));
        // BigInt
        let bproto = self.bigint_proto.clone();
        let bp2 = bproto.clone();
        let bigint_ctor = native(move |it, this, a| {
            if let Value::Obj(o) = &this {
                if o.borrow().proto.as_ref().is_some_and(|p| Rc::ptr_eq(p, &bp2)) {
                    return Err(it.type_error("BigInt is not a constructor"));
                }
            }
            it.to_bigint(&arg(&a, 0), true)
        });
        self.ctor("BigInt", &bproto, bigint_ctor.clone());
        fn this_bigint(it: &mut Interp, t: &Value) -> Result<Rc<bigint::BigInt>, Value> {
            match t {
                Value::BigInt(b) => Ok(b.clone()),
                Value::Obj(o) => match &o.borrow().kind {
                    Kind::Boxed(Value::BigInt(b)) => Ok(b.clone()),
                    _ => Err(it.type_error("not a BigInt")),
                },
                _ => Err(it.type_error("not a BigInt")),
            }
        }
        let bpv = Value::Obj(bproto.clone());
        self.put(&bpv, "toString", native(|it, t, a| {
            let b = this_bigint(it, &t)?;
            let radix = match arg(&a, 0) {
                Value::Undef => 10.0,
                r => r.to_num().trunc(),
            };
            if !(2.0..=36.0).contains(&radix) {
                return Err(it.make_error("RangeError", "toString() radix must be between 2 and 36"));
            }
            Ok(Value::str(&b.to_string_radix(radix as u32)))
        }));
        self.put(&bpv, "toLocaleString", native(|it, t, _| {
            let b = this_bigint(it, &t)?;
            let s = b.to_string_radix(10);
            let (sign, digits) = s.strip_prefix('-').map(|d| ("-", d)).unwrap_or(("", &s));
            let mut out = String::new();
            for (i, c) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i) % 3 == 0 {
                    out.push(',');
                }
                out.push(c);
            }
            Ok(Value::str(&format!("{sign}{out}")))
        }));
        self.put(&bpv, "valueOf", native(|it, t, _| Ok(Value::BigInt(this_bigint(it, &t)?))));
        self.put(&bpv, &format!("{SYM}toStringTag"), Value::str("BigInt"));
        for (name, signed) in [("asIntN", true), ("asUintN", false)] {
            self.put(&bigint_ctor, name, native(move |it, _, a| {
                let bits = arg(&a, 0).to_num();
                if bits.is_nan() || bits < 0.0 || bits > 9007199254740991.0 {
                    return Err(it.make_error("RangeError", "invalid bit count"));
                }
                let bits = bits.trunc().min((1u64 << 30) as f64) as usize;
                let Value::BigInt(b) = it.to_bigint(&arg(&a, 1), false)? else { unreachable!() };
                let v = if signed { Some(b.as_int_n(bits)) } else { b.as_uint_n(bits) };
                v.map(|v| Value::BigInt(Rc::new(v))).ok_or_else(|| it.make_error("RangeError", "maximum BigInt size exceeded"))
            }));
        }

        // The error constructors: callable with or without `new`; the
        // message and cause are own non-enumerable properties.
        let error_ctor = self.global_get("Error");
        for name in ["Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError", "URIError", "AggregateError"] {
            let p = if name == "Error" {
                eproto.clone()
            } else {
                let p = mk_proto();
                p.borrow_mut().proto = Some(eproto.clone());
                p.borrow_mut().set_own("name", Value::str(name));
                p.borrow_mut().set_own("message", Value::str(""));
                p
            };
            let pc = p.clone();
            let aggregate = name == "AggregateError";
            let c = native(move |it, this, a| {
                // With `new`, `this` already has the right prototype (also
                // for subclasses); without it, make the object here.
                let e = match &this {
                    Value::Obj(o) if o.borrow().proto.as_ref().is_some_and(|x| Rc::ptr_eq(x, &pc) || it.proto_chain_has(x, &pc)) && o.borrow().props.is_empty() => this.clone(),
                    _ => {
                        let e = new_obj("Error", Kind::Plain);
                        if let Value::Obj(o) = &e {
                            o.borrow_mut().proto = Some(pc.clone());
                        }
                        e
                    }
                };
                let (msg, opts) = if aggregate { (arg(&a, 1), arg(&a, 2)) } else { (arg(&a, 0), arg(&a, 1)) };
                let Value::Obj(eo) = &e else { unreachable!() };
                eo.borrow_mut().class = "Error";
                if !matches!(msg, Value::Undef) {
                    let m = it.to_prim_hint(&msg, "string")?.to_str();
                    eo.borrow_mut().force_own("message", Value::str(&m));
                    eo.borrow_mut().set_flags("message", NON_ENUM);
                }
                if let Value::Obj(oo) = &opts {
                    if it.has_property(oo, "cause") {
                        let cause = it.get_r(&opts, "cause")?;
                        eo.borrow_mut().force_own("cause", cause);
                        eo.borrow_mut().set_flags("cause", NON_ENUM);
                    }
                }
                if aggregate {
                    let errs = it.collect(&arg(&a, 0))?;
                    eo.borrow_mut().force_own("errors", new_array(errs));
                    eo.borrow_mut().set_flags("errors", NON_ENUM);
                }
                Ok(e)
            });
            if let (Value::Obj(o), Value::Obj(old)) = (&c, &error_ctor) {
                if name != "Error" {
                    // Subclass constructors inherit from Error (static methods).
                    o.borrow_mut().proto = Some(old.clone());
                }
            }
            if let Value::Obj(o) = &c {
                o.borrow_mut().set_own("prototype", Value::Obj(p.clone()));
                o.borrow_mut().set_own("name", Value::str(name));
            }
            p.borrow_mut().props.retain(|(k, _)| &**k != "\u{0}constructor" && &**k != "constructor");
            p.borrow_mut().props.push((Rc::from("\u{0}constructor"), c.clone()));
            p.borrow_mut().set_own("constructor", c.clone());
            self.global.declare(name, c);
        }

        // --------------------------------------------------------------
        // Array iterators and newer methods
        let ap = Self::proto_val(&self.array_proto);
        let values = self.builtin("array_values", native(|it, t, _| {
            let t2 = t.clone();
            Ok(list_iterator(it, Rc::new(move |it, i| {
                let len = it.get(&t2, "length").to_num() as usize;
                (i < len).then(|| it.get(&t2, &i.to_string()))
            })))
        }));
        self.put(&ap, "values", values.clone());
        self.put(&ap, &it_key, values);
        self.put(&ap, "keys", native(|it, t, _| {
            Ok(list_iterator(it, Rc::new(move |it, i| {
                let len = it.get(&t, "length").to_num() as usize;
                (i < len).then(|| Value::Num(i as f64))
            })))
        }));
        self.put(&ap, "entries", native(|it, t, _| {
            Ok(list_iterator(it, Rc::new(move |it, i| {
                let len = it.get(&t, "length").to_num() as usize;
                (i < len).then(|| new_array(vec![Value::Num(i as f64), it.get(&t, &i.to_string())]))
            })))
        }));
        fn find_impl(it: &mut Interp, t: &Value, a: &[Value], from_end: bool) -> Result<Option<(usize, Value)>, Value> {
            let items = arr_items(t).unwrap_or_default();
            let f = arg(a, 0);
            if !f.is_callable() {
                return Err(it.type_error("predicate is not a function"));
            }
            let idx: Vec<usize> = if from_end { (0..items.len()).rev().collect() } else { (0..items.len()).collect() };
            for i in idx {
                if it.call(&f, arg(a, 1), vec![items[i].clone(), Value::Num(i as f64), t.clone()])?.truthy() {
                    return Ok(Some((i, items[i].clone())));
                }
            }
            Ok(None)
        }
        self.put(&ap, "find", native(|it, t, a| Ok(find_impl(it, &t, &a, false)?.map(|x| x.1).unwrap_or(Value::Undef))));
        self.put(&ap, "findIndex", native(|it, t, a| Ok(Value::Num(find_impl(it, &t, &a, false)?.map(|x| x.0 as f64).unwrap_or(-1.0)))));
        self.put(&ap, "findLast", native(|it, t, a| Ok(find_impl(it, &t, &a, true)?.map(|x| x.1).unwrap_or(Value::Undef))));
        self.put(&ap, "findLastIndex", native(|it, t, a| Ok(Value::Num(find_impl(it, &t, &a, true)?.map(|x| x.0 as f64).unwrap_or(-1.0)))));
        self.put(&ap, "includes", native(|_, t, a| {
            let items = arr_items(&t).unwrap_or_default();
            let from = rel_index(&arg(&a, 1), items.len(), 0);
            Ok(Value::Bool(items[from.min(items.len())..].iter().any(|v| same_value_zero(v, &arg(&a, 0)))))
        }));
        self.put(&ap, "fill", native(|_, t, a| {
            if let Value::Obj(o) = &t {
                if let Kind::Array(arr) = &mut o.borrow_mut().kind {
                    let len = arr.len();
                    let s = rel_index(&arg(&a, 1), len, 0);
                    let e = rel_index(&arg(&a, 2), len, len);
                    for x in arr.iter_mut().take(e).skip(s) {
                        *x = arg(&a, 0);
                    }
                }
            }
            Ok(t)
        }));
        self.put(&ap, "at", native(|_, t, a| {
            let items = arr_items(&t).unwrap_or_default();
            let n = arg(&a, 0).to_num().trunc();
            let i = if n < 0.0 { items.len() as f64 + n } else { n };
            Ok(if i >= 0.0 && (i as usize) < items.len() { items[i as usize].clone() } else { Value::Undef })
        }));
        fn flatten(it: &mut Interp, v: &[Value], depth: f64, out: &mut Vec<Value>) {
            for x in v {
                match arr_items(x) {
                    Some(inner) if depth >= 1.0 => flatten(it, &inner, depth - 1.0, out),
                    _ => out.push(x.clone()),
                }
            }
        }
        self.put(&ap, "flat", native(|it, t, a| {
            let d = match arg(&a, 0) {
                Value::Undef => 1.0,
                v => v.to_num(),
            };
            let mut out = Vec::new();
            flatten(it, &arr_items(&t).unwrap_or_default(), d, &mut out);
            Ok(new_array(out))
        }));
        self.put(&ap, "flatMap", native(|it, t, a| {
            let items = arr_items(&t).unwrap_or_default();
            let f = arg(&a, 0);
            let mut out = Vec::new();
            for (i, v) in items.into_iter().enumerate() {
                let r = it.call(&f, arg(&a, 1), vec![v, Value::Num(i as f64), t.clone()])?;
                match arr_items(&r) {
                    Some(inner) => out.extend(inner),
                    None => out.push(r),
                }
            }
            Ok(new_array(out))
        }));
        self.put(&ap, "copyWithin", native(|_, t, a| {
            if let Value::Obj(o) = &t {
                if let Kind::Array(arr) = &mut o.borrow_mut().kind {
                    let len = arr.len();
                    let target = rel_index(&arg(&a, 0), len, 0);
                    let s = rel_index(&arg(&a, 1), len, 0);
                    let e = rel_index(&arg(&a, 2), len, len);
                    let chunk: Vec<Value> = arr[s.min(e)..e].to_vec();
                    for (k, v) in chunk.into_iter().enumerate() {
                        if target + k < len {
                            arr[target + k] = v;
                        }
                    }
                }
            }
            Ok(t)
        }));
        self.put(&ap, "reduceRight", native(|it, t, a| {
            let items = arr_items(&t).unwrap_or_default();
            let f = arg(&a, 0);
            let mut idx: Vec<usize> = (0..items.len()).rev().collect();
            let mut acc = match a.get(1) {
                Some(v) => v.clone(),
                None => match idx.first() {
                    Some(&i) => {
                        idx.remove(0);
                        items[i].clone()
                    }
                    None => return Err(it.type_error("reduce of empty array with no initial value")),
                },
            };
            for i in idx {
                acc = it.call(&f, Value::Undef, vec![acc, items[i].clone(), Value::Num(i as f64), t.clone()])?;
            }
            Ok(acc)
        }));
        self.put(&ap, "toSorted", native(|it, t, a| {
            let copy = new_array(arr_items(&t).unwrap_or_default());
            let sort = it.get_r(&copy, "sort")?;
            it.call(&sort, copy, a)
        }));
        self.put(&ap, "toSpliced", native(|it, t, a| {
            let copy = new_array(arr_items(&t).unwrap_or_default());
            let splice = it.get_r(&copy, "splice")?;
            it.call(&splice, copy.clone(), a)?;
            Ok(copy)
        }));
        self.put(&ap, "with", native(|it, t, a| {
            let mut v = arr_items(&t).unwrap_or_default();
            let n = v.len() as f64;
            let i = arg(&a, 0).to_num();
            let i = if i.is_nan() { 0.0 } else { i.trunc() };
            let i = if i < 0.0 { n + i } else { i };
            if i < 0.0 || i >= n {
                return Err(it.make_error("RangeError", "invalid index"));
            }
            v[i as usize] = arg(&a, 1);
            Ok(new_array(v))
        }));
        self.put(&ap, "toReversed", native(|_, t, _| {
            let mut v = arr_items(&t).unwrap_or_default();
            v.reverse();
            Ok(new_array(v))
        }));
        let array_ctor = self.global_get("Array");
        self.put(&array_ctor, "from", native(|it, _, a| {
            let src = arg(&a, 0);
            let f = arg(&a, 1);
            let items = if src.is_nullish() {
                return Err(it.type_error("Array.from requires an array-like or iterable"));
            } else if matches!(&src, Value::Obj(_)) && !it.get(&src, &format!("{SYM}iterator")).is_callable() {
                // Array-like.
                let len = it.get(&src, "length").to_num();
                let len = if len.is_finite() { len.max(0.0) as usize } else { 0 }.min(1 << 24);
                (0..len).map(|i| it.get(&src, &i.to_string())).collect()
            } else {
                it.collect(&src)?
            };
            if f.is_callable() {
                let mut out = Vec::with_capacity(items.len());
                for (i, v) in items.into_iter().enumerate() {
                    out.push(it.call(&f, arg(&a, 2), vec![v, Value::Num(i as f64)])?);
                }
                return Ok(new_array(out));
            }
            Ok(new_array(items))
        }));
        self.put(&array_ctor, "of", native(|_, _, a| Ok(new_array(a))));

        // --------------------------------------------------------------
        // String
        let sp = Self::proto_val(&self.string_proto);
        let siter = self.builtin("string_iter", native(|it, t, _| {
            let chars: Vec<char> = t.to_str().chars().collect();
            Ok(list_iterator(it, Rc::new(move |_, i| chars.get(i).map(|c| Value::str(&c.to_string())))))
        }));
        self.put(&sp, &it_key, siter);
        self.put(&sp, "includes", native(|_, t, a| {
            let s: Vec<char> = t.to_str().chars().collect();
            let n: Vec<char> = arg(&a, 0).to_str().chars().collect();
            let from = rel_index(&arg(&a, 1), s.len(), 0);
            Ok(Value::Bool(n.is_empty() || (from..s.len()).any(|i| s[i..].starts_with(&n))))
        }));
        self.put(&sp, "startsWith", native(|_, t, a| {
            let s: Vec<char> = t.to_str().chars().collect();
            let n: Vec<char> = arg(&a, 0).to_str().chars().collect();
            let p = rel_index(&arg(&a, 1), s.len(), 0);
            Ok(Value::Bool(s[p..].starts_with(&n)))
        }));
        self.put(&sp, "endsWith", native(|_, t, a| {
            let s: Vec<char> = t.to_str().chars().collect();
            let n: Vec<char> = arg(&a, 0).to_str().chars().collect();
            let e = rel_index(&arg(&a, 1), s.len(), s.len());
            Ok(Value::Bool(s[..e].ends_with(&n)))
        }));
        fn pad(t: &Value, a: &[Value], start: bool) -> Value {
            let s = t.to_str();
            let len = s.chars().count();
            let target = arg(a, 0).to_num().max(0.0).min(1e7) as usize;
            let fill = match arg(a, 1) {
                Value::Undef => " ".to_string(),
                v => v.to_str(),
            };
            if target <= len || fill.is_empty() {
                return Value::str(&s);
            }
            let padding: String = fill.chars().cycle().take(target - len).collect();
            Value::str(&if start { padding + &s } else { s + &padding })
        }
        self.put(&sp, "padStart", native(|_, t, a| Ok(pad(&t, &a, true))));
        self.put(&sp, "padEnd", native(|_, t, a| Ok(pad(&t, &a, false))));
        self.put(&sp, "repeat", native(|it, t, a| {
            let n = arg(&a, 0).to_num();
            if n < 0.0 || n.is_infinite() {
                return Err(it.make_error("RangeError", "invalid count value"));
            }
            let s = t.to_str();
            if s.len() as f64 * n > 1e8 {
                return Err(it.make_error("RangeError", "invalid string length"));
            }
            Ok(Value::str(&s.repeat(n as usize)))
        }));
        self.put(&sp, "trimStart", native(|_, t, _| Ok(Value::str(t.to_str().trim_start()))));
        self.put(&sp, "trimEnd", native(|_, t, _| Ok(Value::str(t.to_str().trim_end()))));
        self.put(&sp, "trimLeft", native(|_, t, _| Ok(Value::str(t.to_str().trim_start()))));
        self.put(&sp, "trimRight", native(|_, t, _| Ok(Value::str(t.to_str().trim_end()))));
        self.put(&sp, "at", native(|_, t, a| {
            let c: Vec<char> = t.to_str().chars().collect();
            let n = arg(&a, 0).to_num().trunc();
            let i = if n < 0.0 { c.len() as f64 + n } else { n };
            Ok(if i >= 0.0 && (i as usize) < c.len() { Value::str(&c[i as usize].to_string()) } else { Value::Undef })
        }));
        self.put(&sp, "codePointAt", native(|_, t, a| {
            let i = arg(&a, 0).to_num() as usize;
            Ok(t.to_str().chars().nth(i).map(|c| Value::Num(c as u32 as f64)).unwrap_or(Value::Undef))
        }));
        self.put(&sp, "normalize", native(|_, t, _| Ok(Value::str(&t.to_str()))));
        self.put(&sp, "replaceAll", native(|it, t, a| {
            let pat = arg(&a, 0);
            if let Value::Obj(o) = &pat {
                if let Kind::RegExp(r) = &o.borrow().kind {
                    if !r.global {
                        return Err(it.type_error("replaceAll must be called with a global RegExp"));
                    }
                }
                let rep = it.get(&Value::Obj(it.string_proto.clone()), "replace");
                return it.call(&rep, t, a);
            }
            let s = t.to_str();
            let p = pat.to_str();
            let r = arg(&a, 1);
            if r.is_callable() {
                let mut out = String::new();
                let mut last = 0;
                let positions: Vec<usize> = if p.is_empty() { (0..=s.len()).filter(|&i| s.is_char_boundary(i)).collect() } else { s.match_indices(&p).map(|(i, _)| i).collect() };
                for pos in positions {
                    out.push_str(&s[last..pos]);
                    out.push_str(&it.call(&r, Value::Undef, vec![Value::str(&p), Value::Num(pos as f64), Value::str(&s)])?.to_str());
                    last = pos + p.len();
                }
                out.push_str(&s[last.min(s.len())..]);
                return Ok(Value::str(&out));
            }
            Ok(Value::str(&s.replace(&p, &r.to_str())))
        }));
        self.put(&sp, "matchAll", native(|it, t, a| {
            let re = arg(&a, 0);
            let s = t.to_str();
            let exec = it.get(&re, "exec");
            let r2 = re.clone();
            if !exec.is_callable() {
                return Err(it.type_error("matchAll needs a RegExp"));
            }
            Ok(list_iterator(it, Rc::new(move |it, _| {
                let m = it.call(&exec, r2.clone(), vec![Value::str(&s)]).ok()?;
                if matches!(m, Value::Null) {
                    return None;
                }
                // Empty matches advance lastIndex.
                if it.get(&m, "0").to_str().is_empty() {
                    let li = it.get(&r2, "lastIndex").to_num();
                    it.put(&r2, "lastIndex", Value::Num(li + 1.0));
                }
                Some(m)
            })))
        }));
        let string_ctor = self.global_get("String");
        self.put(&string_ctor, "raw", native(|it, _, a| {
            let strs = arg(&a, 0);
            let raw = it.get(&strs, "raw");
            let parts = arr_items(&raw).unwrap_or_default();
            let mut out = String::new();
            for (i, p) in parts.iter().enumerate() {
                out.push_str(&p.to_str());
                if i + 1 < parts.len() {
                    out.push_str(&arg(&a, i + 1).to_str());
                }
            }
            Ok(Value::str(&out))
        }));
        self.put(&string_ctor, "fromCodePoint", native(|it, _, a| {
            let mut s = String::new();
            for v in a {
                match char::from_u32(v.to_num() as u32) {
                    Some(c) => s.push(c),
                    None => return Err(it.make_error("RangeError", "invalid code point")),
                }
            }
            Ok(Value::str(&s))
        }));

        // --------------------------------------------------------------
        // Number, Math
        let number_ctor = self.global_get("Number");
        self.put(&number_ctor, "isInteger", native(|_, _, a| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if n.is_finite() && n.trunc() == n)))));
        self.put(&number_ctor, "isSafeInteger", native(|_, _, a| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if n.is_finite() && n.trunc() == n && n.abs() <= 9007199254740991.0)))));
        self.put(&number_ctor, "isFinite", native(|_, _, a| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if n.is_finite())))));
        self.put(&number_ctor, "isNaN", native(|_, _, a| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if n.is_nan())))));
        self.put(&number_ctor, "EPSILON", Value::Num(f64::EPSILON));
        self.put(&number_ctor, "MAX_SAFE_INTEGER", Value::Num(9007199254740991.0));
        self.put(&number_ctor, "MIN_SAFE_INTEGER", Value::Num(-9007199254740991.0));
        let pf = self.global_get("parseFloat");
        let pi = self.global_get("parseInt");
        self.put(&number_ctor, "parseFloat", pf);
        self.put(&number_ctor, "parseInt", pi);
        let math = self.global_get("Math");
        let m1 = |f: fn(f64) -> f64| native(move |_, _, a| Ok(Value::Num(f(arg(&a, 0).to_num()))));
        for (n, f) in [
            ("trunc", f64::trunc as fn(f64) -> f64),
            ("sign", |x: f64| if x.is_nan() { f64::NAN } else if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { x }),
            ("cbrt", f64::cbrt),
            ("log2", f64::log2),
            ("log10", f64::log10),
            ("log1p", f64::ln_1p),
            ("expm1", f64::exp_m1),
            ("sinh", f64::sinh),
            ("cosh", f64::cosh),
            ("tanh", f64::tanh),
            ("asinh", f64::asinh),
            ("acosh", f64::acosh),
            ("atanh", f64::atanh),
            ("fround", |x: f64| x as f32 as f64),
            ("clz32", |x: f64| (if x.is_finite() { x.trunc() as i64 as u32 } else { 0 }).leading_zeros() as f64),
        ] {
            self.put(&math, n, m1(f));
        }
        self.put(&math, "hypot", native(|_, _, a| Ok(Value::Num(a.iter().map(|v| v.to_num().powi(2)).sum::<f64>().sqrt()))));
        self.put(&math, "imul", native(|_, _, a| {
            let i = |v: f64| if v.is_finite() { v.trunc() as i64 as i32 } else { 0 };
            Ok(Value::Num(i(arg(&a, 0).to_num()).wrapping_mul(i(arg(&a, 1).to_num())) as f64))
        }));
        // Math.round: round half up, keeping -0 behaviour simple.
        self.put(&math, "round", native(|_, _, a| {
            let x = arg(&a, 0).to_num();
            Ok(Value::Num(if x.is_finite() { (x + 0.5).floor() } else { x }))
        }));

        // --------------------------------------------------------------
        // Object and Reflect
        let object_ctor = self.global_get("Object");
        self.put(&object_ctor, "assign", native(|it, _, a| {
            let target = arg(&a, 0);
            for src in a.iter().skip(1) {
                for k in it.own_keys(src) {
                    let v = it.get_r(src, &k)?;
                    it.put_r(&target, &k, v)?;
                }
            }
            Ok(target)
        }));
        self.put(&object_ctor, "entries", native(|it, _, a| {
            let o = arg(&a, 0);
            let mut out = Vec::new();
            for k in it.own_keys(&o) {
                let v = it.get_r(&o, &k)?;
                out.push(new_array(vec![Value::str(&k), v]));
            }
            Ok(new_array(out))
        }));
        self.put(&object_ctor, "values", native(|it, _, a| {
            let o = arg(&a, 0);
            let mut out = Vec::new();
            for k in it.own_keys(&o) {
                out.push(it.get_r(&o, &k)?);
            }
            Ok(new_array(out))
        }));
        self.put(&object_ctor, "fromEntries", native(|it, _, a| {
            let o = new_obj("Object", Kind::Plain);
            for e in it.collect(&arg(&a, 0))? {
                let k = it.get(&e, "0");
                let v = it.get(&e, "1");
                let key = it.to_key(&k);
                it.put(&o, &key, v);
            }
            Ok(o)
        }));
        for name in ["freeze", "seal", "preventExtensions"] {
            self.put(&object_ctor, name, native(|_, _, a| {
                if let Value::Obj(o) = &arg(&a, 0) {
                    o.borrow_mut().frozen = true;
                }
                Ok(arg(&a, 0))
            }));
        }
        for name in ["isFrozen", "isSealed"] {
            self.put(&object_ctor, name, native(|_, _, a| Ok(Value::Bool(match &arg(&a, 0) {
                Value::Obj(o) => o.borrow().frozen,
                _ => true,
            }))));
        }
        self.put(&object_ctor, "isExtensible", native(|_, _, a| Ok(Value::Bool(matches!(&arg(&a, 0), Value::Obj(o) if !o.borrow().frozen)))));
        self.put(&object_ctor, "is", native(|_, _, a| Ok(Value::Bool(same_value(&arg(&a, 0), &arg(&a, 1))))));
        // ValidateAndApplyPropertyDescriptor, without the generic-
        // descriptor corner cases: fields left out keep their current value
        // (or default to false for a new property).
        fn define(it: &mut Interp, o: &Value, key: &str, desc: &Value) -> Result<(), Value> {
            let Value::Obj(ob) = o else { return Err(it.type_error("Object.defineProperty called on non-object")) };
            let Value::Obj(d) = desc else { return Err(it.type_error("property description must be an object")) };
            let field = |it: &mut Interp, n: &str| -> Result<Option<Value>, Value> {
                if d.borrow().has_own(n) || it.proto_of(&d.clone()).is_some_and(|p| p.borrow().has_own(n)) {
                    Ok(Some(it.get_r(desc, n)?))
                } else {
                    Ok(None)
                }
            };
            let (value, writable) = (field(it, "value")?, field(it, "writable")?);
            let (get, set) = (field(it, "get")?, field(it, "set")?);
            let (enumerable, configurable) = (field(it, "enumerable")?, field(it, "configurable")?);
            for f in [&get, &set] {
                if let Some(f) = f {
                    if !f.is_callable() && !matches!(f, Value::Undef) {
                        return Err(it.type_error("getter or setter must be a function"));
                    }
                }
            }
            let is_accessor = get.is_some() || set.is_some();
            if is_accessor && (value.is_some() || writable.is_some()) {
                return Err(it.type_error("a property cannot both have accessors and be writable or have a value"));
            }
            let (exists, old) = {
                let b = ob.borrow();
                (b.has_own(key), b.flags(key))
            };
            if !exists && ob.borrow().frozen {
                return Err(it.type_error(&format!("cannot define property {key}, object is not extensible")));
            }
            let flag = |cur: Option<Value>, bit: u8, old: u8, exists: bool| -> bool {
                // true when the attribute is set (enumerable/writable/configurable)
                match cur {
                    Some(v) => v.truthy(),
                    None => exists && old & bit == 0,
                }
            };
            if exists && old & NON_CONFIG != 0 {
                let was_accessor = ob.borrow().accessors.iter().any(|a| &*a.name == key);
                let bad = configurable.as_ref().is_some_and(|c| c.truthy())
                    || enumerable.as_ref().is_some_and(|e| e.truthy() != (old & NON_ENUM == 0))
                    || is_accessor != was_accessor && (is_accessor || value.is_some() || writable.is_some())
                    || (!was_accessor && old & READ_ONLY != 0 && (writable.as_ref().is_some_and(|w| w.truthy()) || value.as_ref().is_some_and(|v| {
                        let cur = ob.borrow().get_own(key).unwrap_or(Value::Undef);
                        !same_value(v, &cur)
                    })));
                if bad {
                    return Err(it.type_error(&format!("cannot redefine property: {key}")));
                }
            }
            let mut bits = 0u8;
            if !flag(enumerable, NON_ENUM, old, exists) {
                bits |= NON_ENUM;
            }
            if !flag(configurable, NON_CONFIG, old, exists) {
                bits |= NON_CONFIG;
            }
            if is_accessor {
                let get = get.filter(|g| g.is_callable());
                let set = set.filter(|s| s.is_callable());
                it.define_accessor(o, key, get, set);
            } else {
                let was_accessor = ob.borrow().accessors.iter().any(|a| &*a.name == key);
                if !flag(writable.clone(), READ_ONLY, if was_accessor { READ_ONLY } else { old }, exists && !was_accessor) {
                    bits |= READ_ONLY;
                }
                let mut b = ob.borrow_mut();
                if was_accessor {
                    if value.is_none() && writable.is_none() {
                        // Only attributes change: keep it an accessor.
                        bits &= !READ_ONLY;
                        b.set_flags(key, bits);
                        return Ok(());
                    }
                    b.accessors.retain(|a| &*a.name != key);
                }
                match value {
                    Some(v) => match &mut b.kind {
                        Kind::Array(arr) if key.parse::<usize>().is_ok_and(|i| i < 1 << 24) => {
                            let i: usize = key.parse().unwrap();
                            if i >= arr.len() {
                                arr.resize(i + 1, Value::Undef);
                            }
                            arr[i] = v;
                        }
                        _ => b.force_own(key, v),
                    },
                    None if !exists || was_accessor => b.force_own(key, Value::Undef),
                    None => {}
                }
            }
            ob.borrow_mut().set_flags(key, bits);
            Ok(())
        }
        self.put(&object_ctor, "defineProperty", native(|it, _, a| {
            let o = arg(&a, 0);
            if !matches!(o, Value::Obj(_)) {
                return Err(it.type_error("Object.defineProperty called on non-object"));
            }
            let k = it.to_key(&arg(&a, 1));
            define(it, &o, &k, &arg(&a, 2))?;
            Ok(o)
        }));
        self.put(&object_ctor, "defineProperties", native(|it, _, a| {
            let o = arg(&a, 0);
            let props = arg(&a, 1);
            for k in it.own_keys(&props) {
                let d = it.get(&props, &k);
                define(it, &o, &k, &d)?;
            }
            Ok(o)
        }));
        self.put(&object_ctor, "getOwnPropertyNames", native(|it, _, a| {
            let o = arg(&a, 0);
            let mut keys: Vec<Value> = it.own_keys_all(&o).iter().map(|k| Value::str(k)).collect();
            if matches!(&o, Value::Obj(x) if matches!(x.borrow().kind, Kind::Array(_))) {
                keys.push(Value::str("length"));
            }
            if o.is_callable() {
                for k in ["name", "length"] {
                    if !keys.iter().any(|x| x.to_str() == k) {
                        keys.insert(0, Value::str(k));
                    }
                }
            }
            Ok(new_array(keys))
        }));
        self.put(&object_ctor, "getOwnPropertySymbols", native(|_, _, a| {
            let mut out = Vec::new();
            if let Value::Obj(o) = &arg(&a, 0) {
                for (k, _) in &o.borrow().props {
                    if k.starts_with(SYM) {
                        out.push(Value::Str(k.clone()));
                    }
                }
            }
            Ok(new_array(out))
        }));
        self.put(&object_ctor, "getOwnPropertyDescriptor", native(|it, _, a| {
            let o = arg(&a, 0);
            let k = it.to_key(&arg(&a, 1));
            let Value::Obj(ob) = &o else { return Ok(Value::Undef) };
            let (acc, has, flags, frozen) = {
                let b = ob.borrow();
                (b.accessors.iter().find(|x| &*x.name == k).map(|x| (x.get.clone(), x.set.clone())), b.has_own(&k), b.flags(&k), b.frozen)
            };
            let d = new_obj("Object", Kind::Plain);
            match acc {
                Some((g, s)) => {
                    it.put(&d, "get", g.unwrap_or(Value::Undef));
                    it.put(&d, "set", s.unwrap_or(Value::Undef));
                }
                None if has => {
                    let v = it.get(&o, &k);
                    it.put(&d, "value", v);
                    let len_of_array = k == "length" && matches!(ob.borrow().kind, Kind::Array(_));
                    it.put(&d, "writable", Value::Bool(!frozen && flags & READ_ONLY == 0));
                    if len_of_array {
                        it.put(&d, "enumerable", Value::Bool(false));
                        it.put(&d, "configurable", Value::Bool(false));
                        return Ok(d);
                    }
                }
                None => return Ok(Value::Undef),
            }
            it.put(&d, "enumerable", Value::Bool(flags & NON_ENUM == 0));
            it.put(&d, "configurable", Value::Bool(!frozen && flags & NON_CONFIG == 0));
            Ok(d)
        }));
        self.put(&object_ctor, "getOwnPropertyDescriptors", native(|it, _, a| {
            let o = arg(&a, 0);
            let gopd = it.get(&it.global_get("Object"), "getOwnPropertyDescriptor");
            let out = new_obj("Object", Kind::Plain);
            for k in it.own_keys_all(&o) {
                let d = it.call(&gopd, Value::Undef, vec![o.clone(), Value::str(&k)])?;
                it.put(&out, &k, d);
            }
            Ok(out)
        }));
        self.put(&object_ctor, "setPrototypeOf", native(|_, _, a| {
            if let Value::Obj(o) = &arg(&a, 0) {
                match arg(&a, 1) {
                    Value::Obj(p) => o.borrow_mut().proto = Some(p),
                    Value::Null => {
                        o.borrow_mut().proto = None;
                        o.borrow_mut().class = "NullProto";
                    }
                    _ => {}
                }
            }
            Ok(arg(&a, 0))
        }));
        self.put(&object_ctor, "getPrototypeOf", native(|it, _, a| {
            Ok(match &arg(&a, 0) {
                Value::Obj(o) => it.proto_of(o).map(Value::Obj).unwrap_or(Value::Null),
                Value::Str(_) => Value::Obj(it.string_proto.clone()),
                Value::Num(_) => Value::Obj(it.number_proto.clone()),
                Value::Bool(_) => Value::Obj(it.boolean_proto.clone()),
                _ => Value::Null,
            })
        }));
        self.put(&object_ctor, "create", native(|it, _, a| {
            let o = new_obj("Object", Kind::Plain);
            match (&o, arg(&a, 0)) {
                (Value::Obj(ob), Value::Obj(p)) => ob.borrow_mut().proto = Some(p),
                (Value::Obj(ob), Value::Null) => ob.borrow_mut().class = "NullProto",
                _ => {}
            }
            let props = arg(&a, 1);
            if !props.is_nullish() {
                for k in it.own_keys(&props) {
                    let d = it.get(&props, &k);
                    define(it, &o, &k, &d)?;
                }
            }
            Ok(o)
        }));
        let op = Self::proto_val(&self.object_proto);
        self.put(&op, "isPrototypeOf", native(|it, t, a| {
            let (Value::Obj(p), Value::Obj(o)) = (&t, &arg(&a, 0)) else { return Ok(Value::Bool(false)) };
            let mut cur = it.proto_of(o);
            while let Some(c) = cur {
                if Rc::ptr_eq(&c, p) {
                    return Ok(Value::Bool(true));
                }
                cur = it.proto_of(&c);
            }
            Ok(Value::Bool(false))
        }));
        self.put(&op, "propertyIsEnumerable", native(|it, t, a| {
            let k = it.to_key(&arg(&a, 0));
            Ok(Value::Bool(matches!(&t, Value::Obj(o) if o.borrow().has_own(&k))))
        }));
        self.put(&op, "toLocaleString", native(|_, t, _| Ok(Value::str(&t.to_str()))));
        let reflect = new_obj("Reflect", Kind::Plain);
        self.put(&reflect, "ownKeys", native(|it, _, a| {
            let o = arg(&a, 0);
            let mut keys: Vec<Value> = it.own_keys_all(&o).iter().map(|k| Value::str(k)).collect();
            if let Value::Obj(ob) = &o {
                let b = ob.borrow();
                keys.extend(b.props.iter().map(|(k, _)| k).chain(b.accessors.iter().map(|a| &a.name)).filter(|k| k.starts_with(SYM)).map(|k| Value::Str(k.clone())));
            }
            Ok(new_array(keys))
        }));
        self.put(&reflect, "has", native(|it, _, a| {
            let k = it.to_key(&arg(&a, 1));
            let mut cur = arg(&a, 0).as_obj().cloned();
            while let Some(c) = cur {
                if c.borrow().has_own(&k) {
                    return Ok(Value::Bool(true));
                }
                cur = it.proto_of(&c);
            }
            Ok(Value::Bool(false))
        }));
        self.put(&reflect, "get", native(|it, _, a| {
            let k = it.to_key(&arg(&a, 1));
            it.get_r(&arg(&a, 0), &k)
        }));
        self.put(&reflect, "set", native(|it, _, a| {
            let k = it.to_key(&arg(&a, 1));
            it.put_r(&arg(&a, 0), &k, arg(&a, 2))?;
            Ok(Value::Bool(true))
        }));
        self.put(&reflect, "apply", native(|it, _, a| {
            let args = arr_items(&arg(&a, 2)).unwrap_or_default();
            it.call(&arg(&a, 0), arg(&a, 1), args)
        }));
        self.put(&reflect, "construct", native(|it, _, a| {
            let args = arr_items(&arg(&a, 1)).unwrap_or_default();
            let nt = match arg(&a, 2) {
                Value::Undef => arg(&a, 0),
                v => v,
            };
            it.construct(&arg(&a, 0), args, &nt)
        }));
        self.put(&reflect, "getPrototypeOf", native(|it, _, a| Ok(arg(&a, 0).as_obj().and_then(|o| it.proto_of(o)).map(Value::Obj).unwrap_or(Value::Null))));
        self.put(&reflect, "defineProperty", native(|it, _, a| {
            let k = it.to_key(&arg(&a, 1));
            define(it, &arg(&a, 0), &k, &arg(&a, 2))?;
            Ok(Value::Bool(true))
        }));
        self.put(&reflect, "deleteProperty", native(|it, _, a| {
            let k = it.to_key(&arg(&a, 1));
            if let Value::Obj(o) = arg(&a, 0) {
                o.borrow_mut().props.retain(|(n, _)| **n != *k);
            }
            Ok(Value::Bool(true))
        }));
        g.declare("Reflect", reflect);

        // --------------------------------------------------------------
        // Boxed primitives: new String / Number / Boolean
        for (name, kind) in [("String", 0), ("Number", 1), ("Boolean", 2)] {
            let old = self.global_get(name);
            let f2 = old.clone();
            let wrapper = native(move |it, this, a| {
                let prim = it.call(&f2, Value::Undef, a)?;
                // `new X(v)` gets a fresh object as `this`.
                if let Value::Obj(o) = &this {
                    let fresh = matches!(o.borrow().kind, Kind::Plain) && o.borrow().props.is_empty();
                    if fresh && o.borrow().proto.is_some() {
                        o.borrow_mut().kind = Kind::Boxed(prim.clone());
                        o.borrow_mut().class = match kind {
                            0 => "String",
                            1 => "Number",
                            _ => "Boolean",
                        };
                        return Ok(this.clone());
                    }
                }
                Ok(prim)
            });
            // Keep the static members of the original constructor.
            if let (Value::Obj(n), Value::Obj(o)) = (&wrapper, &old) {
                let props = o.borrow().props.clone();
                n.borrow_mut().props = props;
            }
            let proto = match kind {
                0 => self.string_proto.clone(),
                1 => self.number_proto.clone(),
                _ => self.boolean_proto.clone(),
            };
            proto.borrow_mut().props.retain(|(k, _)| &**k != "\u{0}constructor");
            self.ctor(name, &proto, wrapper);
        }
        let bp = Self::proto_val(&self.boolean_proto);
        self.put(&bp, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));
        self.put(&bp, "valueOf", native(|_, t, _| Ok(match &t {
            Value::Obj(o) => match &o.borrow().kind {
                Kind::Boxed(v) => v.clone(),
                _ => t.clone(),
            },
            v => v.clone(),
        })));
        let sp2 = Self::proto_val(&self.string_proto);
        self.put(&sp2, "valueOf", native(|_, t, _| Ok(Value::str(&t.to_str()))));
        self.put(&sp2, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));

        // --------------------------------------------------------------
        // Map / Set / WeakMap / WeakSet
        for (name, is_map, weak) in [("Map", true, false), ("Set", false, false), ("WeakMap", true, true), ("WeakSet", false, true)] {
            let proto = if is_map { self.map_proto.clone() } else { self.set_proto.clone() };
            let proto = if weak {
                let p = mk_proto();
                p.borrow_mut().proto = Some(proto);
                p
            } else {
                proto
            };
            let pr = proto.clone();
            let ctor = native(move |it, this, a| {
                let o = new_obj(name_static(is_map, weak), if is_map { Kind::Map(MapData::default()) } else { Kind::Set(MapData::default()) });
                if let Value::Obj(ob) = &o {
                    ob.borrow_mut().proto = match &this {
                        Value::Obj(t) if t.borrow().proto.is_some() => t.borrow().proto.clone(),
                        _ => Some(pr.clone()),
                    };
                }
                let init = arg(&a, 0);
                if !init.is_nullish() {
                    let adder = it.get(&o, if is_map { "set" } else { "add" });
                    for e in it.collect(&init)? {
                        if is_map {
                            let k = it.get(&e, "0");
                            let v = it.get(&e, "1");
                            it.call(&adder, o.clone(), vec![k, v])?;
                        } else {
                            it.call(&adder, o.clone(), vec![e])?;
                        }
                    }
                }
                Ok(o)
            });
            self.ctor(name, &proto, ctor);
        }
        fn name_static(is_map: bool, weak: bool) -> &'static str {
            match (is_map, weak) {
                (true, false) => "Map",
                (false, false) => "Set",
                (true, true) => "WeakMap",
                (false, true) => "WeakSet",
            }
        }
        let mp = Self::proto_val(&self.map_proto);
        self.put(&mp, "get", native(|_, t, a| Ok(map_data(&t, |d| d.get(&arg(&a, 0)).cloned()).flatten().unwrap_or(Value::Undef))));
        self.put(&mp, "set", native(|_, t, a| {
            let k = match arg(&a, 0) {
                Value::Num(n) if n == 0.0 => Value::Num(0.0),
                k => k,
            };
            map_data(&t, |d| d.set(k, arg(&a, 1)));
            Ok(t)
        }));
        self.put(&mp, "has", native(|_, t, a| Ok(Value::Bool(map_data(&t, |d| d.get(&arg(&a, 0)).is_some()).unwrap_or(false)))));
        self.put(&mp, "delete", native(|_, t, a| Ok(Value::Bool(map_data(&t, |d| d.delete(&arg(&a, 0))).unwrap_or(false)))));
        self.put(&mp, "clear", native(|_, t, _| {
            map_data(&t, |d| d.clear());
            Ok(Value::Undef)
        }));
        self.define_accessor(&mp, "size", Some(native(|_, t, _| Ok(Value::Num(map_data(&t, |d| d.len()).unwrap_or(0) as f64)))), None);
        self.put(&mp, "forEach", native(|it, t, a| {
            let f = arg(&a, 0);
            for (k, v) in map_data(&t, |d| d.live()).unwrap_or_default() {
                it.call(&f, arg(&a, 1), vec![v, k, t.clone()])?;
            }
            Ok(Value::Undef)
        }));
        // Live iteration: entries added during iteration are visited.
        fn map_iter(it: &mut Interp, t: Value, mode: u8) -> Value {
            list_iterator(it, Rc::new(move |_, i| {
                let Value::Obj(o) = &t else { return None };
                let b = o.borrow();
                let (Kind::Map(d) | Kind::Set(d)) = &b.kind else { return None };
                // Skip deleted slots: the i-th live entry.
                let e = d.entries.iter().flatten().nth(i)?;
                Some(match mode {
                    0 => e.0.clone(),
                    1 => e.1.clone(),
                    _ => new_array(vec![e.0.clone(), e.1.clone()]),
                })
            }))
        }
        let entries = self.builtin("map_entries", native(|it, t, _| Ok(map_iter(it, t, 2))));
        self.put(&mp, "entries", entries.clone());
        self.put(&mp, &it_key, entries);
        self.put(&mp, "keys", native(|it, t, _| Ok(map_iter(it, t, 0))));
        self.put(&mp, "values", native(|it, t, _| Ok(map_iter(it, t, 1))));
        self.put(&mp, &format!("{SYM}toStringTag"), Value::str("Map"));
        let stp = Self::proto_val(&self.set_proto);
        self.put(&stp, "add", native(|_, t, a| {
            let k = match arg(&a, 0) {
                Value::Num(n) if n == 0.0 => Value::Num(0.0),
                k => k,
            };
            map_data(&t, |d| d.set(k.clone(), k));
            Ok(t)
        }));
        self.put(&stp, "has", native(|_, t, a| Ok(Value::Bool(map_data(&t, |d| d.get(&arg(&a, 0)).is_some()).unwrap_or(false)))));
        self.put(&stp, "delete", native(|_, t, a| Ok(Value::Bool(map_data(&t, |d| d.delete(&arg(&a, 0))).unwrap_or(false)))));
        self.put(&stp, "clear", native(|_, t, _| {
            map_data(&t, |d| d.clear());
            Ok(Value::Undef)
        }));
        self.define_accessor(&stp, "size", Some(native(|_, t, _| Ok(Value::Num(map_data(&t, |d| d.len()).unwrap_or(0) as f64)))), None);
        self.put(&stp, "forEach", native(|it, t, a| {
            let f = arg(&a, 0);
            for (k, _) in map_data(&t, |d| d.live()).unwrap_or_default() {
                it.call(&f, arg(&a, 1), vec![k.clone(), k, t.clone()])?;
            }
            Ok(Value::Undef)
        }));
        let svalues = self.builtin("set_values", native(|it, t, _| Ok(map_iter(it, t, 0))));
        self.put(&stp, "values", svalues.clone());
        self.put(&stp, "keys", svalues.clone());
        self.put(&stp, &it_key, svalues);
        self.put(&stp, "entries", native(|it, t, _| Ok(map_iter(it, t, 2))));

        // --------------------------------------------------------------
        // Generators
        let gp = Self::proto_val(&self.generator_proto);
        let gen_of = |it: &mut Interp, t: &Value| -> Result<Rc<RefCell<exec::Generator>>, Value> {
            if let Value::Obj(o) = t {
                if let Kind::Generator(g) = &o.borrow().kind {
                    return Ok(g.clone());
                }
            }
            Err(it.type_error("not a generator"))
        };
        self.put(&gp, "next", native(move |it, t, a| {
            let g = gen_of(it, &t)?;
            it.generator_resume(&g, Resume::Next(arg(&a, 0)))
        }));
        self.put(&gp, "return", native(move |it, t, a| {
            let g = gen_of(it, &t)?;
            it.generator_resume(&g, Resume::Return(arg(&a, 0)))
        }));
        self.put(&gp, "throw", native(move |it, t, a| {
            let g = gen_of(it, &t)?;
            it.generator_resume(&g, Resume::Throw(arg(&a, 0)))
        }));
        self.put(&gp, &it_key, native(|_, t, _| Ok(t)));
        self.put(&gp, &format!("{SYM}toStringTag"), Value::str("Generator"));
        let agp = Self::proto_val(&self.async_generator_proto);
        for (name, kind) in [("next", 0), ("return", 1), ("throw", 2)] {
            self.put(&agp, name, native(move |it, t, a| {
                let g = gen_of(it, &t)?;
                let v = arg(&a, 0);
                it.generator_resume(&g, match kind {
                    0 => Resume::Next(v),
                    1 => Resume::Return(v),
                    _ => Resume::Throw(v),
                })
            }));
        }
        self.put(&agp, &format!("{SYM}asyncIterator"), native(|_, t, _| Ok(t)));

        // --------------------------------------------------------------
        // Promise
        let pp = Self::proto_val(&self.promise_proto);
        let promise_proto = self.promise_proto.clone();
        let promise_ctor = native(move |it, this, a| {
            let exec = arg(&a, 0);
            if !exec.is_callable() {
                return Err(it.type_error("Promise resolver is not a function"));
            }
            let p = it.new_promise();
            if let (Value::Obj(t), Value::Obj(po)) = (&this, &p) {
                if let Some(pr) = t.borrow().proto.clone() {
                    if !Rc::ptr_eq(&pr, &promise_proto) {
                        po.borrow_mut().proto = Some(pr);
                    }
                }
            }
            let (res, rej) = it.resolvers(&p);
            if let Err(e) = it.call(&exec, Value::Undef, vec![res, rej.clone()]) {
                it.call(&rej, Value::Undef, vec![e])?;
            }
            Ok(p)
        });
        let pproto = self.promise_proto.clone();
        let promise_ctor = self.ctor("Promise", &pproto, promise_ctor);
        self.put(&pp, "then", native(|it, t, a| Ok(it.promise_then(&t, arg(&a, 0), arg(&a, 1)))));
        self.put(&pp, "catch", native(|it, t, a| Ok(it.promise_then(&t, Value::Undef, arg(&a, 0)))));
        self.put(&pp, "finally", native(|it, t, a| {
            let f = arg(&a, 0);
            if !f.is_callable() {
                return Ok(it.promise_then(&t, f.clone(), f));
            }
            let (f1, f2) = (f.clone(), f);
            let ok = native(move |it, _, v| {
                let r = it.call(&f1, Value::Undef, vec![])?;
                let p = it.promise_resolve_value(r);
                let val = arg(&v, 0);
                Ok(it.promise_then(&p, native(move |_, _, _| Ok(val.clone())), Value::Undef))
            });
            let err = native(move |it, _, v| {
                let r = it.call(&f2, Value::Undef, vec![])?;
                let p = it.promise_resolve_value(r);
                let e = arg(&v, 0);
                Ok(it.promise_then(&p, native(move |_, _, _| Err(e.clone())), Value::Undef))
            });
            Ok(it.promise_then(&t, ok, err))
        }));
        self.put(&pp, &format!("{SYM}toStringTag"), Value::str("Promise"));
        self.put(&promise_ctor, "resolve", native(|it, _, a| Ok(it.promise_resolve_value(arg(&a, 0)))));
        self.put(&promise_ctor, "reject", native(|it, _, a| {
            let p = it.new_promise();
            it.reject_promise(&p, arg(&a, 0));
            Ok(p)
        }));
        // all / allSettled / any / race
        for mode in 0..4u8 {
            let name = ["all", "allSettled", "any", "race"][mode as usize];
            self.put(&promise_ctor, name, native(move |it, _, a| {
                let items = it.collect(&arg(&a, 0))?;
                let result = it.new_promise();
                let n = items.len();
                let values = Rc::new(RefCell::new(vec![Value::Undef; n]));
                let left = Rc::new(Cell::new(n));
                if n == 0 && mode != 3 {
                    if mode == 2 {
                        let e = it.make_error("AggregateError", "all promises were rejected");
                        it.reject_promise(&result, e);
                    } else {
                        it.resolve_promise(&result, new_array(vec![]));
                    }
                    return Ok(result);
                }
                for (i, item) in items.into_iter().enumerate() {
                    let p = it.promise_resolve_value(item);
                    let (r1, r2, v1, v2, l1, l2) = (result.clone(), result.clone(), values.clone(), values.clone(), left.clone(), left.clone());
                    let ok = native(move |it, _, a| {
                        let v = arg(&a, 0);
                        match mode {
                            0 | 1 => {
                                let entry = if mode == 1 {
                                    let o = new_obj("Object", Kind::Plain);
                                    it.put(&o, "status", Value::str("fulfilled"));
                                    it.put(&o, "value", v);
                                    o
                                } else {
                                    v
                                };
                                v1.borrow_mut()[i] = entry;
                                l1.set(l1.get() - 1);
                                if l1.get() == 0 {
                                    let all = new_array(v1.borrow().clone());
                                    it.resolve_promise(&r1, all);
                                }
                            }
                            _ => it.resolve_promise(&r1, v),
                        }
                        Ok(Value::Undef)
                    });
                    let err = native(move |it, _, a| {
                        let e = arg(&a, 0);
                        match mode {
                            1 => {
                                let o = new_obj("Object", Kind::Plain);
                                it.put(&o, "status", Value::str("rejected"));
                                it.put(&o, "reason", e);
                                v2.borrow_mut()[i] = o;
                                l2.set(l2.get() - 1);
                                if l2.get() == 0 {
                                    let all = new_array(v2.borrow().clone());
                                    it.resolve_promise(&r2, all);
                                }
                            }
                            2 => {
                                v2.borrow_mut()[i] = e;
                                l2.set(l2.get() - 1);
                                if l2.get() == 0 {
                                    let err = it.make_error("AggregateError", "all promises were rejected");
                                    let errs = new_array(v2.borrow().clone());
                                    it.put(&err, "errors", errs);
                                    it.reject_promise(&r2, err);
                                }
                            }
                            _ => it.reject_promise(&r2, e),
                        }
                        Ok(Value::Undef)
                    });
                    it.promise_then(&p, ok, err);
                }
                Ok(result)
            }));
        }

        // --------------------------------------------------------------
        // Globals: globalThis, eval, timers, queueMicrotask, URI functions
        let gt = new_obj("global", Kind::Host(Rc::new(|_| None), Rc::new(|_, _| false)));
        let gscope = self.global.clone();
        if let Value::Obj(o) = &gt {
            let (g1, g2) = (gscope.clone(), gscope);
            o.borrow_mut().kind = Kind::Host(Rc::new(move |k| g1.lookup(k)), Rc::new(move |k, v| {
                g2.declare(k, v);
                true
            }));
        }
        g.declare("globalThis", gt);
        g.declare("eval", native(|it, _, a| match arg(&a, 0) {
            Value::Str(s) => it.eval_nested(&s),
            v => Ok(v),
        }));
        g.declare("setTimeout", native(|it, _, a| {
            let id = it.add_timer(arg(&a, 0), arg(&a, 1).to_num(), a.iter().skip(2).cloned().collect(), false);
            Ok(Value::Num(id as f64))
        }));
        g.declare("setInterval", native(|it, _, a| {
            let id = it.add_timer(arg(&a, 0), arg(&a, 1).to_num(), a.iter().skip(2).cloned().collect(), true);
            Ok(Value::Num(id as f64))
        }));
        for name in ["clearTimeout", "clearInterval"] {
            g.declare(name, native(|it, _, a| {
                it.clear_timer(arg(&a, 0).to_num() as u64);
                Ok(Value::Undef)
            }));
        }
        // Used by `for await`: the async iterator of a value, or its sync
        // iterator adapted to one (CreateAsyncFromSyncIterator).
        g.declare("\u{0}asyncIter", native(|it, _, a| {
            let o = arg(&a, 0);
            let m = it.get_r(&o, &format!("{SYM}asyncIterator"))?;
            if !m.is_nullish() {
                if !m.is_callable() {
                    return Err(it.type_error("Symbol.asyncIterator is not a function"));
                }
                return it.call(&m, o, vec![]);
            }
            let m = it.get_r(&o, &format!("{SYM}iterator"))?;
            if !m.is_callable() {
                return Err(it.type_error("object is not async iterable"));
            }
            let sync = it.call(&m, o, vec![])?;
            let next_fn = it.get_r(&sync, "next")?;
            let w = new_obj("Object", Kind::Plain);
            // Turns a sync step result into a promise of {value, done}.
            fn settle_step(it: &mut Interp, r: Result<Value, Value>) -> Value {
                let p = it.new_promise();
                let r = match r {
                    Ok(Value::Obj(o)) => Ok(Value::Obj(o)),
                    Ok(_) => Err(it.type_error("iterator result is not an object")),
                    Err(e) => Err(e),
                };
                match r {
                    Err(e) => it.reject_promise(&p, e),
                    Ok(r) => {
                        let done = match it.get_r(&r, "done") {
                            Ok(d) => d.truthy(),
                            Err(e) => {
                                it.reject_promise(&p, e);
                                return p;
                            }
                        };
                        let value = match it.get_r(&r, "value") {
                            Ok(v) => v,
                            Err(e) => {
                                it.reject_promise(&p, e);
                                return p;
                            }
                        };
                        let vp = it.promise_resolve_value(value);
                        let (p1, p2) = (p.clone(), p.clone());
                        let ok = native(move |it, _, a| {
                            let r = it.iter_result(arg(&a, 0), done);
                            it.resolve_promise(&p1, r);
                            Ok(Value::Undef)
                        });
                        let err = native(move |it, _, a| {
                            it.reject_promise(&p2, arg(&a, 0));
                            Ok(Value::Undef)
                        });
                        it.promise_then(&vp, ok, err);
                    }
                }
                p
            }
            let (s1, s2) = (sync.clone(), sync.clone());
            it.put(&w, "next", native(move |it, _, a| {
                let r = it.call(&next_fn, s1.clone(), a.into_iter().take(1).collect());
                Ok(settle_step(it, r))
            }));
            it.put(&w, "return", native(move |it, _, a| {
                let ret = match it.get_r(&s2, "return") {
                    Ok(r) => r,
                    Err(e) => return Ok(settle_step(it, Err(e))),
                };
                if ret.is_nullish() {
                    let r = it.iter_result(arg(&a, 0), true);
                    return Ok(it.promise_resolve_value(r));
                }
                let r = it.call(&ret, s2.clone(), a.into_iter().take(1).collect());
                Ok(settle_step(it, r))
            }));
            Ok(w)
        }));
        g.declare("queueMicrotask", native(|it, _, a| {
            it.jobs.push_back((arg(&a, 0), vec![]));
            Ok(Value::Undef)
        }));
        fn uri_encode(s: &str, keep: &str) -> String {
            let mut out = String::new();
            for c in s.chars() {
                if c.is_ascii_alphanumeric() || keep.contains(c) {
                    out.push(c);
                } else {
                    let mut buf = [0u8; 4];
                    for b in c.encode_utf8(&mut buf).bytes() {
                        out.push_str(&format!("%{b:02X}"));
                    }
                }
            }
            out
        }
        fn uri_decode(s: &str, reserved: &str) -> Option<String> {
            let b = s.as_bytes();
            let mut out = Vec::new();
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'%' {
                    let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                    let v = u8::from_str_radix(h, 16).ok()?;
                    if v < 0x80 && reserved.contains(v as char) {
                        out.extend_from_slice(&b[i..i + 3]);
                    } else {
                        out.push(v);
                    }
                    i += 3;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            String::from_utf8(out).ok()
        }
        g.declare("encodeURIComponent", native(|_, _, a| Ok(Value::str(&uri_encode(&arg(&a, 0).to_str(), "-_.!~*'()")))));
        g.declare("encodeURI", native(|_, _, a| Ok(Value::str(&uri_encode(&arg(&a, 0).to_str(), "-_.!~*'();/?:@&=+$,#")))));
        g.declare("decodeURIComponent", native(|it, _, a| uri_decode(&arg(&a, 0).to_str(), "").map(|s| Value::str(&s)).ok_or_else(|| it.make_error("URIError", "URI malformed"))));
        g.declare("decodeURI", native(|it, _, a| uri_decode(&arg(&a, 0).to_str(), ";/?:@&=+$,#").map(|s| Value::str(&s)).ok_or_else(|| it.make_error("URIError", "URI malformed"))));
        g.declare("escape", native(|_, _, a| Ok(Value::str(&uri_encode(&arg(&a, 0).to_str(), "@*_+-./")))));
        g.declare("unescape", native(|_, _, a| Ok(Value::str(&uri_decode(&arg(&a, 0).to_str(), "").unwrap_or_default()))));
        self.generic_array_methods();
    }
}
