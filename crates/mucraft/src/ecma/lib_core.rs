//! Object, Function, Array, Symbol, Reflect, Proxy, errors and what goes
//! through things.

use super::object::{name_text, MOST, R};
use super::value::*;
use super::vm::{Input, Interp};
use std::rc::Rc;

pub fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or_default()
}

impl Interp {
    /// A function that makes objects, under its name in the world.
    pub fn class(&mut self, name: &str, length: usize, proto: &ObjRc, f: impl Fn(&mut Interp, &Value, &[Value]) -> R + 'static) -> ObjRc {
        let c = self.native(name, length, f);
        c.borrow_mut().props.put(key::PROTOTYPE, 0, proto.clone().into());
        proto.borrow_mut().props.put(key::CONSTRUCTOR, QUIET, c.clone().into());
        self.global.borrow_mut().props.put(Key::from(name), QUIET, c.clone().into());
        c
    }

    /// Whether `new` was used; asked once at the beginning.
    pub fn is_new(&mut self) -> bool {
        !std::mem::take(&mut self.new_target).is_undef()
    }

    pub fn need_new(&mut self, name: &str) -> R<()> {
        if self.is_new() { Ok(()) } else { Err(self.type_error(&format!("Class constructor {name} cannot be invoked without 'new'"))) }
    }

    pub fn put_global(&self, name: &str, v: impl Into<Value>) {
        self.global.borrow_mut().props.put(Key::from(name), QUIET, v.into());
    }

    fn need_call(&mut self, f: &Value) -> R<()> {
        if f.is_callable() { Ok(()) } else { Err(self.type_error(&format!("{} is not a function", f.text()))) }
    }

    fn need_obj(&mut self, v: &Value, what: &str) -> R<ObjRc> {
        match v {
            Value::Obj(o) => Ok(o.clone()),
            v => {
                let t = v.text();
                Err(self.type_error(&format!("{what} called on non-object {t}")))
            }
        }
    }

    /// The element at `i`, or nothing for a gap.
    fn there(&mut self, o: &Value, i: usize) -> R<Option<Value>> {
        let Value::Obj(r) = o else { return self.elem(o, &i.into()).map(Some) };
        if let Kind::Array(a) = &r.borrow().kind {
            match a.get(i) {
                Some(Value::Hole) | None => {}
                Some(Value::Pair(_)) => {}
                Some(v) => return Ok(Some(v.clone())),
            }
        }
        let k = Key::index(i as u32);
        self.find(r, k, o)
    }
}

fn is_array(v: &Value) -> bool {
    match v {
        Value::Obj(o) => {
            let b = o.borrow();
            match &b.kind {
                Kind::Array(_) => b.class == "Array",
                Kind::Proxy(t, _) => is_array(&t.clone().into()),
                _ => false,
            }
        }
        _ => false,
    }
}

pub fn setup(it: &mut Interp) {
    let g = it.global.clone();
    for (n, v) in [("undefined", Value::Undef), ("NaN", f64::NAN.into()), ("Infinity", f64::INFINITY.into())] {
        g.borrow_mut().props.put(Key::from(n), 0, v);
    }
    it.put_global("globalThis", g);
    iterators(it);
    errors(it);
    object(it);
    function(it);
    array(it);
    symbol(it);
    reflect(it);
    boolean(it);
}

fn tag(o: &ObjRc, name: &str) {
    o.borrow_mut().props.put(TO_STRING_TAG, CHANGE, name.into());
}

fn iterators(it: &mut Interp) {
    let p = it.p.clone();
    let this = |it: &Interp, k: Key| {
        let f = it.native(&name_text(Some(k)).text(), 0, |_, this, _| Ok(this.clone()));
        Value::Obj(f)
    };
    let f = this(it, ITERATOR);
    p.iterator.borrow_mut().props.put(ITERATOR, QUIET, f);
    let next = it.native("next", 0, |it, this, _| {
        let Value::Obj(o) = this else { return Err(it.type_error("next method called on incompatible receiver")) };
        let v = it.walk(o)?;
        let done = v.is_none();
        Ok(it.iter_result(v.unwrap_or_default(), done))
    });
    it.p.walk_next = next.clone();
    for (o, n) in [(&p.array_walk, "Array Iterator"), (&p.string_walk, "String Iterator"), (&p.map_walk, "Map Iterator"), (&p.set_walk, "Set Iterator")] {
        o.borrow_mut().props.put(key::NEXT, QUIET, next.clone().into());
        tag(o, n);
    }
    let gen = p.generator.clone();
    let next = it.native("next", 1, |it, this, a| {
        let Value::Obj(o) = this else { return Err(it.type_error("next method called on incompatible receiver")) };
        let (v, done) = it.resume(o, Input::Send(arg(a, 0)))?;
        Ok(it.iter_result(v, done))
    });
    it.p.generator_next = next.clone();
    gen.borrow_mut().props.put(key::NEXT, QUIET, next.into());
    it.method(&gen, "return", 1, |it, this, a| {
        let Value::Obj(o) = this else { return Err(it.type_error("return method called on incompatible receiver")) };
        let (v, done) = it.resume(o, Input::Return(arg(a, 0)))?;
        Ok(it.iter_result(v, done))
    });
    it.method(&gen, "throw", 1, |it, this, a| {
        let Value::Obj(o) = this else { return Err(it.type_error("throw method called on incompatible receiver")) };
        let (v, done) = it.resume(o, Input::Throw(arg(a, 0)))?;
        Ok(it.iter_result(v, done))
    });
    tag(&gen, "Generator");
    let ag = p.async_generator.clone();
    let f = this(it, ASYNC_ITERATOR);
    ag.borrow_mut().props.put(ASYNC_ITERATOR, QUIET, f);
    it.method(&ag, "next", 1, |it, this, a| it.ask_stream(this, Input::Send(arg(a, 0))));
    it.method(&ag, "return", 1, |it, this, a| it.ask_stream(this, Input::Return(arg(a, 0))));
    it.method(&ag, "throw", 1, |it, this, a| it.ask_stream(this, Input::Throw(arg(a, 0))));
    tag(&ag, "AsyncGenerator");
    // Helpers of iterators.
    let i = &p.iterator;
    it.method(i, "toArray", 0, |it, this, _| {
        let l = it.rest_of(this)?;
        Ok(it.array(l))
    });
    it.method(i, "forEach", 1, |it, this, a| {
        let f = arg(a, 0);
        let mut n = 0;
        it.through(this, |it, v| {
            it.call(&f, &Value::Undef, &[v, n.into()])?;
            n += 1;
            Ok(true)
        })?;
        Ok(Value::Undef)
    });
    it.method(i, "map", 1, |it, this, a| {
        let (l, f) = (it.rest_of(this)?, arg(a, 0));
        let l = l.into_iter().enumerate().map(|(i, v)| it.call(&f, &Value::Undef, &[v, i.into()])).collect::<R<Vec<_>>>()?;
        Ok(it.walker(Walk::List(l.into_iter())))
    });
    it.method(i, "filter", 1, |it, this, a| {
        let (l, f) = (it.rest_of(this)?, arg(a, 0));
        let mut out = Vec::new();
        for (i, v) in l.into_iter().enumerate() {
            if it.call(&f, &Value::Undef, &[v.clone(), i.into()])?.truthy() {
                out.push(v);
            }
        }
        Ok(it.walker(Walk::List(out.into_iter())))
    });
    it.method(i, "take", 1, |it, this, a| {
        let n = it.to_int(&arg(a, 0))?;
        let mut out = Vec::new();
        if n > 0.0 {
            it.through(this, |_, v| {
                out.push(v);
                Ok((out.len() as f64) < n)
            })?;
        }
        Ok(it.walker(Walk::List(out.into_iter())))
    });
    it.method(i, "drop", 1, |it, this, a| {
        let n = it.to_int(&arg(a, 0))?.max(0.0) as usize;
        let l = it.rest_of(this)?;
        Ok(it.walker(Walk::List(l.into_iter().skip(n).collect::<Vec<_>>().into_iter())))
    });
}

impl Interp {
    fn through(&mut self, v: &Value, mut f: impl FnMut(&mut Interp, Value) -> R<bool>) -> R<()> {
        let (it, next) = self.iter_of(v.clone())?;
        while let Some(x) = self.iter_next(&it, &next)? {
            if !f(self, x)? {
                return self.iter_close(&it, &next);
            }
        }
        Ok(())
    }

    fn rest_of(&mut self, v: &Value) -> R<Vec<Value>> {
        let mut l = Vec::new();
        self.through(v, |_, x| {
            l.push(x);
            Ok(true)
        })?;
        Ok(l)
    }
}

fn errors(it: &mut Interp) {
    let base = it.p.error.clone();
    let make_error = |name: &'static str, p: ObjRc| {
        move |it: &mut Interp, _: &Value, a: &[Value]| {
            it.is_new();
            let many = name == "AggregateError";
            let m = arg(a, many as usize);
            let o = make(Kind::Error, "Error", Some(p.clone()));
            let text = if m.is_undef() { None } else { Some(it.to_text(&m)?) };
            {
                let mut b = o.borrow_mut();
                b.props.push(key::STACK, QUIET, match &text {
                    Some(t) if t.bytes() > 0 => format!("{name}: {t}").into(),
                    _ => name.into(),
                });
                if let Some(t) = text {
                    b.props.push(key::MESSAGE, QUIET, t.into());
                }
            }
            if let Value::Obj(x) = arg(a, 1 + many as usize) {
                if let Some(c) = it.find(&x, key::CAUSE, &x.clone().into())? {
                    o.borrow_mut().props.push(key::CAUSE, QUIET, c);
                }
            }
            if many {
                let l = it.list(&arg(a, 0))?;
                let l = it.array(l);
                o.borrow_mut().props.push(key::ERRORS, QUIET, l);
            }
            Ok(o.into())
        }
    };
    let c = it.class("Error", 1, &base, make_error("Error", base.clone()));
    base.borrow_mut().props.put(key::NAME, QUIET, "Error".into());
    base.borrow_mut().props.put(key::MESSAGE, QUIET, "".into());
    it.method(&base, "toString", 0, |it, this, _| {
        let n = it.get(this, key::NAME)?;
        let n = if n.is_undef() { "Error".into() } else { it.to_text(&n)? };
        let m = it.get(this, key::MESSAGE)?;
        let m = if m.is_undef() { "".into() } else { it.to_text(&m)? };
        Ok(if n.is_empty() { m.into() } else if m.is_empty() { n.into() } else { format!("{n}: {m}").into() })
    });
    it.method(&c, "captureStackTrace", 1, |it, _, a| {
        if let Value::Obj(o) = arg(a, 0) {
            let t = Value::Obj(o.clone()).to_str();
            it.define(&o, key::STACK, QUIET, t.into())?;
        }
        Ok(Value::Undef)
    });
    c.borrow_mut().props.put(Key::from("stackTraceLimit"), OPEN, 10.0.into());
    for n in ["TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError", "URIError", "AggregateError"] {
        let p = make(Kind::Plain, "Object", Some(base.clone()));
        let e = it.class(n, 1, &p, make_error(n, p.clone()));
        e.borrow_mut().proto = Some(c.clone());
        p.borrow_mut().props.put(key::NAME, QUIET, n.into());
        p.borrow_mut().props.put(key::MESSAGE, QUIET, "".into());
        it.p.errors.push((n, p));
    }
}

fn object(it: &mut Interp) {
    let p = it.p.object.clone();
    let c = it.class("Object", 1, &p, |it, _, a| {
        it.is_new();
        match arg(a, 0) {
            Value::Undef | Value::Null => Ok(it.object().into()),
            v => it.to_object(&v).map(Value::Obj),
        }
    });
    it.method(&p, "hasOwnProperty", 1, |it, this, a| {
        let k = it.key(&arg(a, 0))?;
        let o = it.to_object(this)?;
        Ok(it.own(&o, k)?.is_some().into())
    });
    it.method(&c, "hasOwn", 2, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let k = it.key(&arg(a, 1))?;
        Ok(it.own(&o, k)?.is_some().into())
    });
    it.method(&p, "isPrototypeOf", 1, |it, this, a| {
        let (Value::Obj(p), Value::Obj(o)) = (this, arg(a, 0)) else { return Ok(false.into()) };
        let mut at = it.proto(&o)?;
        while let Some(x) = at {
            if Rc::ptr_eq(&x, p) {
                return Ok(true.into());
            }
            at = it.proto(&x)?;
        }
        Ok(false.into())
    });
    it.method(&p, "propertyIsEnumerable", 1, |it, this, a| {
        let k = it.key(&arg(a, 0))?;
        let o = it.to_object(this)?;
        Ok(it.own(&o, k)?.is_some_and(|x| x.0 & LIST != 0).into())
    });
    it.method(&p, "valueOf", 0, |it, this, _| it.to_object(this).map(Value::Obj));
    it.method(&p, "toLocaleString", 0, |it, this, _| {
        let f = it.get(this, key::TO_STRING)?;
        it.call(&f, this, &[])
    });
    it.method(&p, "toString", 0, |it, this, _| {
        let class: Str = match this {
            Value::Undef => "Undefined".into(),
            Value::Null => "Null".into(),
            v => {
                let o = it.to_object(v)?;
                let t = it.get(v, TO_STRING_TAG)?;
                let b = o.borrow();
                match t {
                    Value::Str(t) => t,
                    _ if is_array(&Value::Obj(o.clone())) => "Array".into(),
                    _ => match &b.kind {
                        Kind::Func(_) | Kind::Native(_) => "Function",
                        Kind::Proxy(..) if b.is_callable() => "Function",
                        Kind::Error => "Error",
                        Kind::RegExp(_) => "RegExp",
                        Kind::Date(_) => "Date",
                        Kind::Boxed(Value::Sym(_) | Value::BigInt(_)) => "Object",
                        Kind::Boxed(_) | Kind::Array(_) => b.class,
                        _ => "Object",
                    }
                    .into(),
                }
            }
        };
        Ok(format!("[object {class}]").into())
    });
    let get = it.native("get __proto__", 0, |it, this, _| match this {
        Value::Obj(o) => Ok(it.proto(o)?.into()),
        v => Ok(it.proto_of(v).into()),
    });
    let set = it.native("set __proto__", 1, |it, this, a| {
        if let (Value::Obj(o), p @ (Value::Obj(_) | Value::Null)) = (this, arg(a, 0)) {
            if !it.set_proto(o, p.as_obj().cloned()) {
                return Err(it.type_error("Cyclic __proto__ value"));
            }
        }
        Ok(Value::Undef)
    });
    p.borrow_mut().props.put(key::PROTO, CHANGE, Value::Pair(Rc::new((get.into(), set.into()))));
    for (n, get) in [("__defineGetter__", true), ("__defineSetter__", false)] {
        it.method(&p, n, 2, move |it, this, a| {
            let o = it.to_object(this)?;
            let k = it.key(&arg(a, 0))?;
            let old = it.own(&o, k)?.map(|x| x.1);
            let (r, w) = if let Some(Value::Pair(p)) = old { (p.0.clone(), p.1.clone()) } else { Default::default() };
            let v = if get { (arg(a, 1), w) } else { (r, arg(a, 1)) };
            it.define(&o, k, LIST | CHANGE, Value::Pair(Rc::new(v)))?;
            Ok(Value::Undef)
        });
    }
    it.method(&c, "getPrototypeOf", 1, |it, _, a| match arg(a, 0) {
        Value::Obj(o) => Ok(it.proto(&o)?.into()),
        v => {
            it.to_object(&v)?;
            Ok(it.proto_of(&v).into())
        }
    });
    it.method(&c, "setPrototypeOf", 2, |it, _, a| {
        let p = arg(a, 1);
        if !matches!(p, Value::Obj(_) | Value::Null) {
            return Err(it.type_error(&format!("Object prototype may only be an Object or null: {}", p.text())));
        }
        if let Value::Obj(o) = arg(a, 0) {
            if !it.set_proto(&o, p.as_obj().cloned()) {
                return Err(it.type_error("Cyclic __proto__ value"));
            }
        }
        Ok(arg(a, 0))
    });
    it.method(&c, "create", 2, |it, _, a| {
        let p = arg(a, 0);
        if !matches!(p, Value::Obj(_) | Value::Null) {
            return Err(it.type_error(&format!("Object prototype may only be an Object or null: {}", p.text())));
        }
        let o = make(Kind::Plain, "Object", p.as_obj().cloned());
        if !arg(a, 1).is_undef() {
            define_all(it, &o, &arg(a, 1))?;
        }
        Ok(o.into())
    });
    it.method(&c, "defineProperty", 3, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Object.defineProperty")?;
        let k = it.key(&arg(a, 1))?;
        define_one(it, &o, k, &arg(a, 2))?;
        Ok(o.into())
    });
    it.method(&c, "defineProperties", 2, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Object.defineProperties")?;
        define_all(it, &o, &arg(a, 1))?;
        Ok(o.into())
    });
    it.method(&c, "getOwnPropertyDescriptor", 2, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let k = it.key(&arg(a, 1))?;
        Ok(match it.own(&o, k)? {
            Some((f, v)) => it.descriptor(f, &v),
            None => Value::Undef,
        })
    });
    it.method(&c, "getOwnPropertyDescriptors", 1, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let mut l = Vec::new();
        for k in it.own_keys(&o)? {
            if let Some((f, v)) = it.own(&o, k)? {
                l.push((k, it.descriptor(f, &v)));
            }
        }
        Ok(it.record(l))
    });
    it.method(&c, "getOwnPropertyNames", 1, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let l = it.own_keys(&o)?.into_iter().filter(|k| !k.is_symbol()).map(Key::value).collect();
        Ok(it.array(l))
    });
    it.method(&c, "getOwnPropertySymbols", 1, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let l = it.own_keys(&o)?.into_iter().filter(|k| k.is_symbol()).map(Key::value).collect();
        Ok(it.array(l))
    });
    it.method(&c, "keys", 1, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let l = it.listed(&o)?.into_iter().map(Key::value).collect();
        Ok(it.array(l))
    });
    it.method(&c, "values", 1, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let l = it.listed(&o)?.into_iter().map(|k| it.get(&arg(a, 0), k)).collect::<R<_>>()?;
        Ok(it.array(l))
    });
    it.method(&c, "entries", 1, |it, _, a| {
        let o = it.to_object(&arg(a, 0))?;
        let l = it.listed(&o)?.into_iter().map(|k| Ok(vec![k.value(), it.get(&arg(a, 0), k)?])).collect::<R<Vec<_>>>()?;
        let l = l.into_iter().map(|p| it.array(p)).collect();
        Ok(it.array(l))
    });
    it.method(&c, "fromEntries", 1, |it, _, a| {
        let o = it.object();
        it.each(&arg(a, 0), |it, e| {
            let (k, v) = (it.elem(&e, &0.0.into())?, it.elem(&e, &1.0.into())?);
            let k = it.key(&k)?;
            it.define(&o, k, OPEN, v)
        })?;
        Ok(o.into())
    });
    it.method(&c, "assign", 2, |it, _, a| {
        let o = Value::Obj(it.to_object(&arg(a, 0))?);
        for s in a.iter().skip(1).filter(|s| !s.is_nullish()) {
            let from = it.to_object(s)?;
            for k in it.own_keys(&from)? {
                if it.own(&from, k)?.is_some_and(|p| p.0 & LIST != 0) {
                    let v = it.get(s, k)?;
                    it.set(&o, k, v)?;
                }
            }
        }
        Ok(o)
    });
    it.method(&c, "is", 2, |_, _, a| Ok(same(&arg(a, 0), &arg(a, 1)).into()));
    it.method(&c, "groupBy", 2, |it, _, a| {
        let o = make(Kind::Plain, "Object", None);
        let mut n = 0;
        it.each(&arg(a, 0), |it, v| {
            let k = it.call(&arg(a, 1), &Value::Undef, &[v.clone(), n.into()])?;
            let k = it.key(&k)?;
            n += 1;
            let l = o.borrow().props.get(k).map(|p| p.1.clone());
            match l {
                Some(Value::Obj(l)) => if let Kind::Array(l) = &mut l.borrow_mut().kind { l.push(v) },
                _ => {
                    let l = it.array(vec![v]);
                    o.borrow_mut().props.push(k, OPEN, l);
                }
            }
            Ok(true)
        })?;
        Ok(o.into())
    });
    // How far an object is closed: 0 takes no more, 1 nothing is taken out
    // either, 2 nothing is changed.
    for (n, how) in [("preventExtensions", 0), ("seal", 1), ("freeze", 2)] {
        it.method(&c, n, 1, move |it, _, a| {
            if let Value::Obj(o) = arg(a, 0) {
                it.fill(&o);
                let mut b = o.borrow_mut();
                if let Kind::Proxy(..) | Kind::Typed(..) = b.kind {
                    return Ok(arg(a, 0));
                }
                b.closed = true;
                b.frozen |= how == 2;
                b.props.each(|f, _| match how {
                    0 => {}
                    1 => *f &= !CHANGE,
                    _ => *f &= LIST,
                });
            }
            Ok(arg(a, 0))
        });
    }
    for (n, how) in [("isExtensible", 0), ("isSealed", 1), ("isFrozen", 2)] {
        it.method(&c, n, 1, move |_, _, a| {
            let Value::Obj(o) = arg(a, 0) else { return Ok((how != 0).into()) };
            let b = o.borrow();
            let elements = matches!(&b.kind, Kind::Array(a) if !a.is_empty()) && !b.frozen;
            Ok(match how {
                0 => !b.closed,
                1 => b.closed && !elements && b.props.iter().all(|p| p.1 & CHANGE == 0),
                _ => b.closed && !elements && b.props.iter().all(|p| p.1 & (CHANGE | WRITE) == 0),
            }
            .into())
        });
    }
}

fn define_one(it: &mut Interp, o: &ObjRc, k: Key, d: &Value) -> R<()> {
    let old = it.own(o, k)?;
    let (f, v) = it.from_descriptor(d, old)?;
    if it.define(o, k, f, v)? { Ok(()) } else { Err(it.type_error(&format!("Cannot redefine property: {}", k.text()))) }
}

fn define_all(it: &mut Interp, o: &ObjRc, l: &Value) -> R<()> {
    let from = it.to_object(l)?;
    for k in it.own_keys(&from)? {
        if it.own(&from, k)?.is_some_and(|p| p.0 & LIST != 0) {
            let d = it.get(l, k)?;
            define_one(it, o, k, &d)?;
        }
    }
    Ok(())
}

fn function(it: &mut Interp) {
    let p = it.p.function.clone();
    let c = it.class("Function", 1, &p, |it, _, a| {
        it.is_new();
        of_text(it, a, "function")
    });
    let _ = c;
    p.borrow_mut().props.put(key::NAME, CHANGE, "".into());
    p.borrow_mut().props.put(key::LENGTH, CHANGE, 0.0.into());
    it.method(&p, "call", 1, |it, this, a| it.call(this, a.first().unwrap_or(&Value::Undef), a.get(1..).unwrap_or(&[])));
    it.method(&p, "apply", 2, |it, this, a| {
        let l = it.items(&arg(a, 1))?;
        it.call(this, &arg(a, 0), &l)
    });
    it.method(&p, "bind", 1, |it, this, a| {
        it.need_call(this)?;
        let (f, me, first) = (this.clone(), arg(a, 0), a.get(1..).unwrap_or(&[]).to_vec());
        let name = it.get(this, key::NAME)?;
        let n = it.get(this, key::LENGTH)?.to_num() - first.len() as f64;
        let bound = it.native(&format!("bound {}", name.text()), n.max(0.0) as usize, move |it, _, a| {
            let l = [&first[..], a].concat();
            if it.is_new() { it.construct(&f, &l, &f) } else { it.call(&f, &me, &l) }
        });
        let k = it.p.bound;
        let mut b = bound.borrow_mut();
        b.props.push(k, 0, this.clone());
        if let Value::Obj(o) = this {
            b.proto = o.borrow().proto.clone();
        }
        drop(b);
        Ok(bound.into())
    });
    it.method(&p, "toString", 0, |it, this, _| {
        let Value::Obj(o) = this else { return Err(it.type_error("Function.prototype.toString requires that 'this' be a Function")) };
        if let Kind::Func(c) = &o.borrow().kind {
            if let Some(s) = c.code.source.as_ref().and_then(|s| s.text.get(c.code.from..c.code.to)) {
                return Ok(s.into());
            }
        }
        if !this.is_callable() {
            return Err(it.type_error("Function.prototype.toString requires that 'this' be a Function"));
        }
        let n = it.get(this, key::NAME)?;
        Ok(format!("function {}() {{ [native code] }}", n.text()).into())
    });
    let has = it.native("[Symbol.hasInstance]", 1, |it, this, a| Ok(it.is_made_by(&arg(a, 0), this)?.into()));
    p.borrow_mut().props.put(HAS_INSTANCE, 0, has.clone().into());
    it.p.has_instance = Some(has);
    // Those of generators and so on are only reached through functions.
    it.method(&it.global.clone(), "eval", 1, |it, _, a| match arg(a, 0) {
        Value::Str(s) => it.run_script(&s, "eval", true),
        v => Ok(v),
    });
}

fn of_text(it: &mut Interp, a: &[Value], kind: &str) -> R {
    let l = a.iter().map(|v| it.to_text(v)).collect::<R<Vec<Str>>>()?;
    let (body, params) = l.split_last().map_or(("", &[][..]), |(b, p)| (&**b, p));
    let params = params.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(",");
    it.function_of(&params, body, kind)
}

/// Puts a list in order; the function says whether the first may stay
/// before the second.
pub fn sorted(it: &mut Interp, mut v: Vec<Value>, before: &mut dyn FnMut(&mut Interp, &Value, &Value) -> R<bool>) -> R<Vec<Value>> {
    let n = v.len();
    // Short runs first, by putting each into its place.
    let run = 8;
    for s in (0..n).step_by(run) {
        for i in s + 1..(s + run).min(n) {
            let mut j = i;
            while j > s && !before(it, &v[j - 1], &v[j])? {
                v.swap(j - 1, j);
                j -= 1;
            }
        }
    }
    let mut w = run;
    while w < n {
        let mut out = Vec::with_capacity(n);
        for s in (0..n).step_by(2 * w) {
            let (m, e) = ((s + w).min(n), (s + 2 * w).min(n));
            let (mut i, mut j) = (s, m);
            while i < m && j < e {
                if before(it, &v[i], &v[j])? {
                    out.push(std::mem::take(&mut v[i]));
                    i += 1;
                } else {
                    out.push(std::mem::take(&mut v[j]));
                    j += 1;
                }
            }
            out.extend(v[i..m].iter_mut().chain([]).map(std::mem::take));
            out.extend(v[j..e].iter_mut().map(std::mem::take));
        }
        v = out;
        w *= 2;
    }
    Ok(v)
}

fn sort_values(it: &mut Interp, l: Vec<Value>, f: &Value, numbers: bool) -> R<Vec<Value>> {
    let n = l.len();
    let mut l: Vec<Value> = l.into_iter().filter(|v| !v.is_undef()).collect();
    if f.is_undef() && numbers {
        l.sort_by(|a, b| a.to_num().total_cmp(&b.to_num()));
    } else if f.is_undef() {
        let mut k = l.into_iter().map(|v| Ok((it.to_text(&v)?, v))).collect::<R<Vec<_>>>()?;
        k.sort_by(|a, b| order(&a.0, &b.0));
        l = k.into_iter().map(|x| x.1).collect();
    } else {
        it.need_call(f)?;
        l = sorted(it, l, &mut |it, a, b| {
            let r = it.call(f, &Value::Undef, &[a.clone(), b.clone()])?;
            let r = if let Value::Num(n) = r { n } else { it.to_number(&r)? };
            Ok(r <= 0.0 || r.is_nan())
        })?;
    }
    l.resize(n, Value::Undef);
    Ok(l)
}

/// Changes the elements of a true array.
fn with<T>(o: &Value, f: impl FnOnce(&mut Vec<Value>) -> T) -> Option<T> {
    let Value::Obj(o) = o else { return None };
    let mut b = o.borrow_mut();
    if b.frozen || b.closed {
        return None;
    }
    if let Kind::Array(a) = &mut b.kind { Some(f(a)) } else { None }
}

/// Goes through what is there: the function gets the value and the place,
/// and says whether to go on.
fn walk(it: &mut Interp, o: &Value, gaps: bool, mut f: impl FnMut(&mut Interp, Value, usize) -> R<bool>) -> R<()> {
    let n = it.length_of(o)?;
    for i in 0..n {
        let v = match it.there(o, i)? {
            Some(v) => v,
            None if gaps => Value::Undef,
            None => continue,
        };
        if !f(it, v, i)? {
            break;
        }
    }
    Ok(())
}

fn flat(it: &mut Interp, l: &Value, depth: f64, out: &mut Vec<Value>) -> R<()> {
    walk(it, l, false, |it, v, _| {
        if depth >= 1.0 && is_array(&v) { flat(it, &v, depth - 1.0, out)? } else { out.push(v) }
        Ok(true)
    })
}

fn array(it: &mut Interp) {
    let p = it.p.array.clone();
    let c = it.class("Array", 1, &p, |it, _, a| {
        it.is_new();
        if let [Value::Num(n)] = a {
            if *n < 0.0 || *n != n.trunc() || *n > MOST as f64 {
                return Err(it.error("RangeError", "Invalid array length"));
            }
            return Ok(it.array(vec![Value::Hole; *n as usize]));
        }
        Ok(it.array(a.to_vec()))
    });
    it.getter(&c, SPECIES, |_, this| Ok(this.clone()));
    it.method(&c, "isArray", 1, |_, _, a| Ok(is_array(&arg(a, 0)).into()));
    it.method(&c, "of", 0, |it, _, a| Ok(it.array(a.to_vec())));
    it.method(&c, "from", 1, |it, this, a| {
        let (from, f, me) = (arg(a, 0), arg(a, 1), arg(a, 2));
        if from.is_nullish() {
            return Err(it.type_error(&format!("{} is not iterable", from.text())));
        }
        let walks = !it.get(&from, ITERATOR)?.is_nullish();
        let mut l = if walks { it.list(&from)? } else { it.items(&from)? };
        if !f.is_undef() {
            it.need_call(&f)?;
            l = l.into_iter().enumerate().map(|(i, v)| it.call(&f, &me, &[v, i.into()])).collect::<R<_>>()?;
        }
        derived(it, this, l)
    });
    p.borrow_mut().props.put(key::LENGTH, WRITE, 0.0.into());

    it.method(&p, "at", 1, |it, this, a| {
        let n = it.length_of(this)? as f64;
        let i = it.to_int(&arg(a, 0))?;
        let i = if i < 0.0 { n + i } else { i };
        if i < 0.0 || i >= n { Ok(Value::Undef) } else { it.elem(this, &i.into()) }
    });
    it.method(&p, "concat", 1, |it, this, a| {
        let mut out = Vec::new();
        let me = Value::Obj(it.to_object(this)?);
        for v in std::iter::once(&me).chain(a) {
            let spread = match v {
                Value::Obj(_) => {
                    let s = it.get(v, CONCAT_SPREADABLE)?;
                    if s.is_undef() { is_array(v) } else { s.truthy() }
                }
                _ => false,
            };
            if spread {
                let n = it.length_of(v)?;
                for i in 0..n {
                    let x = it.there(v, i)?;
                    out.push(x.unwrap_or(Value::Hole));
                }
            } else {
                out.push(v.clone());
            }
        }
        species(it, this, out)
    });
    it.method(&p, "copyWithin", 2, |it, this, a| {
        let n = it.length_of(this)?;
        let to = it.place(a.first(), n, 0)?;
        let (from, end) = (it.place(a.get(1), n, 0)?, it.place(a.get(2), n, n)?);
        let l = (from..end.max(from)).map(|i| it.elem(this, &i.into())).collect::<R<Vec<_>>>()?;
        for (i, v) in l.into_iter().enumerate().take(n - to) {
            it.set(this, Key::index((to + i) as u32), v)?;
        }
        Ok(this.clone())
    });
    it.method(&p, "fill", 1, |it, this, a| {
        let n = it.length_of(this)?;
        let (from, end) = (it.place(a.get(1), n, 0)?, it.place(a.get(2), n, n)?);
        for i in from..end {
            it.set(this, Key::index(i as u32), arg(a, 0))?;
        }
        Ok(this.clone())
    });
    it.method(&p, "push", 1, |it, this, a| {
        if let Some(n) = with(this, |l| {
            l.extend_from_slice(a);
            l.len()
        }) {
            return Ok(n.into());
        }
        let n = it.length_of(this)?;
        for (i, v) in a.iter().enumerate() {
            it.set(this, Key::index((n + i) as u32), v.clone())?;
        }
        it.set(this, key::LENGTH, (n + a.len()).into())?;
        Ok((n + a.len()).into())
    });
    it.method(&p, "pop", 0, |it, this, _| {
        if let Some(v) = with(this, Vec::pop) {
            return Ok(match v {
                None | Some(Value::Hole) => Value::Undef,
                Some(v) => v,
            });
        }
        let n = it.length_of(this)?;
        let v = if n > 0 { it.elem(this, &(n - 1).into())? } else { Value::Undef };
        if let (Value::Obj(o), true) = (this, n > 0) {
            it.delete(o, Key::index(n as u32 - 1))?;
        }
        it.set(this, key::LENGTH, n.saturating_sub(1).into())?;
        Ok(v)
    });
    it.method(&p, "shift", 0, |it, this, _| {
        if let Some(v) = with(this, |l| if l.is_empty() { Value::Undef } else { l.remove(0) }) {
            return Ok(if let Value::Hole = v { Value::Undef } else { v });
        }
        let mut l = it.items(this)?;
        let v = if l.is_empty() { Value::Undef } else { l.remove(0) };
        replace(it, this, l)?;
        Ok(v)
    });
    it.method(&p, "unshift", 1, |it, this, a| {
        if let Some(n) = with(this, |l| {
            l.splice(0..0, a.iter().cloned());
            l.len()
        }) {
            return Ok(n.into());
        }
        let l = [a, &it.items(this)?].concat();
        let n = l.len();
        replace(it, this, l)?;
        Ok(n.into())
    });
    it.method(&p, "splice", 2, |it, this, a| {
        let n = it.length_of(this)?;
        let from = it.place(a.first(), n, 0)?;
        let count = match a.len() {
            0 => 0,
            1 => n - from,
            _ => it.to_int(&a[1])?.clamp(0.0, (n - from) as f64) as usize,
        };
        let new = a.get(2..).unwrap_or(&[]).to_vec();
        if let Some(l) = with(this, |l| l.splice(from..from + count, new.iter().cloned()).collect::<Vec<_>>()) {
            return species(it, this, l);
        }
        let mut l = it.items(this)?;
        let gone: Vec<Value> = l.splice(from..from + count, new).collect();
        replace(it, this, l)?;
        species(it, this, gone)
    });
    it.method(&p, "slice", 2, |it, this, a| {
        let n = it.length_of(this)?;
        let (from, end) = (it.place(a.first(), n, 0)?, it.place(a.get(1), n, n)?);
        let mut l = Vec::with_capacity(end.saturating_sub(from));
        for i in from..end {
            l.push(it.there(this, i)?.unwrap_or(Value::Hole));
        }
        species(it, this, l)
    });
    it.method(&p, "reverse", 0, |it, this, _| {
        if with(this, |l| l.reverse()).is_none() {
            let mut l = it.items(this)?;
            l.reverse();
            replace(it, this, l)?;
        }
        Ok(this.clone())
    });
    it.method(&p, "sort", 1, |it, this, a| {
        let numbers = is_typed(this);
        let mut l = Vec::new();
        let n = it.length_of(this)?;
        for i in 0..n {
            l.extend(it.there(this, i)?);
        }
        let mut l = sort_values(it, l, &arg(a, 0), numbers)?;
        let gaps = n - l.len();
        if let Some(()) = with(this, |to| {
            to.clear();
            to.append(&mut l);
            to.resize(n, Value::Hole);
        }) {
            return Ok(this.clone());
        }
        let m = l.len();
        for (i, v) in l.into_iter().enumerate() {
            it.set(this, Key::index(i as u32), v)?;
        }
        if let (Value::Obj(o), true) = (this, gaps > 0) {
            for i in m..n {
                it.delete(o, Key::index(i as u32))?;
            }
        }
        Ok(this.clone())
    });
    it.method(&p, "toSorted", 1, |it, this, a| {
        let l = it.items(this)?;
        let l = sort_values(it, l, &arg(a, 0), is_typed(this))?;
        species(it, this, l)
    });
    it.method(&p, "toReversed", 0, |it, this, _| {
        let mut l = it.items(this)?;
        l.reverse();
        species(it, this, l)
    });
    it.method(&p, "toSpliced", 2, |it, this, a| {
        let mut l = it.items(this)?;
        let from = it.place(a.first(), l.len(), 0)?;
        let count = match a.len() {
            0 => 0,
            1 => l.len() - from,
            _ => it.to_int(&a[1])?.clamp(0.0, (l.len() - from) as f64) as usize,
        };
        l.splice(from..from + count, a.get(2..).unwrap_or(&[]).to_vec());
        Ok(it.array(l))
    });
    it.method(&p, "with", 2, |it, this, a| {
        let mut l = it.items(this)?;
        let i = it.to_int(&arg(a, 0))?;
        let i = if i < 0.0 { i + l.len() as f64 } else { i };
        if i < 0.0 || i >= l.len() as f64 {
            return Err(it.error("RangeError", &format!("Invalid index : {i}")));
        }
        l[i as usize] = arg(a, 1);
        species(it, this, l)
    });
    it.method(&p, "join", 1, |it, this, a| {
        let sep = if arg(a, 0).is_undef() { ",".into() } else { it.to_text(&arg(a, 0))? };
        join(it, this, &sep, false).map(Value::Str)
    });
    it.method(&p, "toString", 0, |it, this, _| {
        let f = it.get(this, key::JOIN)?;
        if f.is_callable() { it.call(&f, this, &[]) } else { Ok("[object Object]".into()) }
    });
    it.method(&p, "toLocaleString", 0, |it, this, _| join(it, this, &",".into(), true).map(Value::Str));

    it.method(&p, "forEach", 1, |it, this, a| {
        let (f, me) = (arg(a, 0), arg(a, 1));
        it.need_call(&f)?;
        walk(it, this, false, |it, v, i| it.call(&f, &me, &[v, i.into(), this.clone()]).map(|_| true))?;
        Ok(Value::Undef)
    });
    it.method(&p, "map", 1, |it, this, a| {
        let (f, me) = (arg(a, 0), arg(a, 1));
        it.need_call(&f)?;
        let n = it.length_of(this)?;
        let mut out = Vec::with_capacity(n.min(MOST));
        walk(it, this, false, |it, v, i| {
            out.resize(i, Value::Hole);
            out.push(it.call(&f, &me, &[v, i.into(), this.clone()])?);
            Ok(true)
        })?;
        out.resize(n, Value::Hole);
        species(it, this, out)
    });
    it.method(&p, "filter", 1, |it, this, a| {
        let (f, me) = (arg(a, 0), arg(a, 1));
        it.need_call(&f)?;
        let mut out = Vec::new();
        walk(it, this, false, |it, v, i| {
            if it.call(&f, &me, &[v.clone(), i.into(), this.clone()])?.truthy() {
                out.push(v);
            }
            Ok(true)
        })?;
        species(it, this, out)
    });
    for (n, all) in [("some", false), ("every", true)] {
        it.method(&p, n, 1, move |it, this, a| {
            let (f, me) = (arg(a, 0), arg(a, 1));
            it.need_call(&f)?;
            let mut r = all;
            walk(it, this, false, |it, v, i| {
                r = it.call(&f, &me, &[v, i.into(), this.clone()])?.truthy();
                Ok(r == all)
            })?;
            Ok(r.into())
        });
    }
    for (n, place, last) in [("find", false, false), ("findIndex", true, false), ("findLast", false, true), ("findLastIndex", true, true)] {
        it.method(&p, n, 1, move |it, this, a| {
            let (f, me) = (arg(a, 0), arg(a, 1));
            it.need_call(&f)?;
            let n = it.length_of(this)?;
            for i in 0..n {
                let i = if last { n - 1 - i } else { i };
                let v = it.elem(this, &i.into())?;
                if it.call(&f, &me, &[v.clone(), i.into(), this.clone()])?.truthy() {
                    return Ok(if place { i.into() } else { v });
                }
            }
            Ok(if place { (-1.0).into() } else { Value::Undef })
        });
    }
    for (n, right) in [("reduce", false), ("reduceRight", true)] {
        it.method(&p, n, 1, move |it, this, a| {
            let f = arg(a, 0);
            it.need_call(&f)?;
            let n = it.length_of(this)?;
            let mut all = a.get(1).cloned();
            for i in 0..n {
                let i = if right { n - 1 - i } else { i };
                let Some(v) = it.there(this, i)? else { continue };
                all = Some(match all {
                    None => v,
                    Some(x) => it.call(&f, &Value::Undef, &[x, v, i.into(), this.clone()])?,
                });
            }
            all.ok_or_else(|| it.type_error("Reduce of empty array with no initial value"))
        });
    }
    it.method(&p, "includes", 1, |it, this, a| {
        let v = arg(a, 0);
        let n = it.length_of(this)?;
        for i in it.place(a.get(1), n, 0)?..n {
            if same_zero(&it.elem(this, &i.into())?, &v) {
                return Ok(true.into());
            }
        }
        Ok(false.into())
    });
    it.method(&p, "indexOf", 1, |it, this, a| {
        let v = arg(a, 0);
        let n = it.length_of(this)?;
        for i in it.place(a.get(1), n, 0)?..n {
            if it.there(this, i)?.is_some_and(|x| strict_eq(&x, &v)) {
                return Ok(i.into());
            }
        }
        Ok((-1.0).into())
    });
    it.method(&p, "lastIndexOf", 1, |it, this, a| {
        let v = arg(a, 0);
        let n = it.length_of(this)?;
        let end = match a.get(1) {
            Some(x) => {
                let i = it.to_int(x)?;
                if i < 0.0 { (n as f64 + i + 1.0).max(0.0) as usize } else { (i + 1.0).min(n as f64) as usize }
            }
            None => n,
        };
        for i in (0..end).rev() {
            if it.there(this, i)?.is_some_and(|x| strict_eq(&x, &v)) {
                return Ok(i.into());
            }
        }
        Ok((-1.0).into())
    });
    it.method(&p, "flat", 0, |it, this, a| {
        let d = if arg(a, 0).is_undef() { 1.0 } else { it.to_int(&arg(a, 0))? };
        let mut out = Vec::new();
        flat(it, this, d, &mut out)?;
        Ok(it.array(out))
    });
    it.method(&p, "flatMap", 1, |it, this, a| {
        let (f, me) = (arg(a, 0), arg(a, 1));
        let mut out = Vec::new();
        walk(it, this, false, |it, v, i| {
            let r = it.call(&f, &me, &[v, i.into(), this.clone()])?;
            if is_array(&r) { flat(it, &r, 0.0, &mut out)? } else { out.push(r) }
            Ok(true)
        })?;
        Ok(it.array(out))
    });
    for (n, part) in [("keys", Part::Keys), ("values", Part::Values), ("entries", Part::Both)] {
        it.method(&p, n, 0, move |it, this, _| {
            let o = it.to_object(this)?;
            Ok(it.walker(Walk::Array(o.into(), 0, part)))
        });
    }
    let values = p.borrow().props.get(Key::from("values")).and_then(|v| v.1.as_obj().cloned());
    if let Some(v) = values {
        it.p.array_values = v.clone();
        p.borrow_mut().props.put(ITERATOR, QUIET, v.clone().into());
        it.p.arguments.borrow_mut().props.put(ITERATOR, QUIET, v.into());
    }
    let hidden = ["at", "copyWithin", "entries", "fill", "find", "findIndex", "findLast", "findLastIndex", "flat", "flatMap", "includes", "keys", "toReversed", "toSorted", "toSpliced", "values"];
    let u = make(Kind::Plain, "Object", None);
    hidden.iter().for_each(|n| u.borrow_mut().props.push(Key::from(*n), OPEN, true.into()));
    p.borrow_mut().props.put(UNSCOPABLES, CHANGE, u.into());
}

fn is_typed(v: &Value) -> bool {
    matches!(v, Value::Obj(o) if matches!(o.borrow().kind, Kind::Typed(..)))
}

/// An array of the class that `this` is.
fn derived(it: &mut Interp, class: &Value, l: Vec<Value>) -> R {
    let plain = !it.is_constructor(class) || matches!(class, Value::Obj(o) if matches!(o.borrow().kind, Kind::Native(_)));
    if plain {
        return Ok(it.array(l));
    }
    let o = it.construct(class, &[], class)?;
    let n = l.len();
    for (i, v) in l.into_iter().enumerate() {
        it.set(&o, Key::index(i as u32), v)?;
    }
    it.set(&o, key::LENGTH, n.into())?;
    Ok(o)
}

/// An array of the same kind as `this`.
fn species(it: &mut Interp, this: &Value, l: Vec<Value>) -> R {
    if let Value::Obj(o) = this {
        let typed = if let Kind::Typed(.., e) = &o.borrow().kind { Some(*e) } else { None };
        if let Some(e) = typed {
            return it.typed(e, &l);
        }
        let own = matches!(&o.borrow().proto, Some(p) if !Rc::ptr_eq(p, &it.p.array));
        if own && is_array(this) {
            let c = it.get(this, key::CONSTRUCTOR)?;
            if let Value::Obj(_) = c {
                let c = it.get(&c, SPECIES)?;
                if !c.is_nullish() {
                    return derived(it, &c, l);
                }
            }
        }
    }
    Ok(it.array(l))
}

/// Gives something like an array other elements.
fn replace(it: &mut Interp, o: &Value, l: Vec<Value>) -> R<()> {
    let (old, n) = (it.length_of(o)?, l.len());
    for (i, v) in l.into_iter().enumerate() {
        it.set(o, Key::index(i as u32), v)?;
    }
    if let Value::Obj(r) = o {
        for i in n..old {
            it.delete(r, Key::index(i as u32))?;
        }
    }
    if is_typed(o) { Ok(()) } else { it.set(o, key::LENGTH, n.into()) }
}

fn join(it: &mut Interp, o: &Value, sep: &Str, local: bool) -> R<Str> {
    // One that is in itself is empty there.
    thread_local!(static OPEN_ONES: std::cell::RefCell<Vec<*const u8>> = const { std::cell::RefCell::new(Vec::new()) });
    let me = o.as_obj().map_or(std::ptr::null(), |o| Rc::as_ptr(o) as *const u8);
    if OPEN_ONES.with_borrow(|l| l.contains(&me)) {
        return Ok("".into());
    }
    OPEN_ONES.with_borrow_mut(|l| l.push(me));
    let r = (|| {
        let n = it.length_of(o)?;
        let mut s = String::new();
        for i in 0..n {
            if i > 0 {
                s.push_str(sep);
            }
            let v = it.elem(o, &i.into())?;
            if v.is_nullish() {
                continue;
            }
            if local {
                let f = it.get(&v, Key::from("toLocaleString"))?;
                s.push_str(&it.call(&f, &v, &[])?.text());
            } else {
                s.push_str(&it.to_text(&v)?);
            }
            if s.len() > 1 << 29 {
                return Err(it.error("RangeError", "Invalid string length"));
            }
        }
        Ok(s.into())
    })();
    OPEN_ONES.with_borrow_mut(Vec::pop);
    r
}

fn symbol(it: &mut Interp) {
    let p = it.p.symbol.clone();
    let c = it.class("Symbol", 0, &p, |it, _, a| {
        if it.is_new() {
            return Err(it.type_error("Symbol is not a constructor"));
        }
        let n = if arg(a, 0).is_undef() { "".into() } else { it.to_text(&arg(a, 0))? };
        Ok(Value::Sym(Key::symbol(&n)))
    });
    for (n, k) in known_symbols() {
        c.borrow_mut().props.put(Key::from(n), 0, Value::Sym(k));
    }
    let known: Rc<std::cell::RefCell<Vec<(Str, Key)>>> = Default::default();
    let l = known.clone();
    it.method(&c, "for", 1, move |it, _, a| {
        let n = it.to_text(&arg(a, 0))?;
        let old = l.borrow().iter().find(|x| x.0 == n).map(|x| x.1);
        Ok(Value::Sym(old.unwrap_or_else(|| {
            let k = Key::symbol(&n);
            l.borrow_mut().push((n, k));
            k
        })))
    });
    it.method(&c, "keyFor", 1, move |_, _, a| {
        let Value::Sym(k) = arg(a, 0) else { return Ok(Value::Undef) };
        Ok(known.borrow().iter().find(|x| x.1 == k).map_or(Value::Undef, |x| x.0.clone().into()))
    });
    let own = |it: &mut Interp, v: &Value| match v {
        Value::Sym(k) => Ok(*k),
        Value::Obj(o) => match &o.borrow().kind {
            Kind::Boxed(Value::Sym(k)) => Ok(*k),
            _ => Err(()),
        },
        _ => Err(()),
    }
    .map_err(|_| it.type_error("this is no symbol"));
    it.method(&p, "toString", 0, move |it, this, _| Ok(Value::Sym(own(it, this)?).text().into()));
    it.method(&p, "valueOf", 0, move |it, this, _| Ok(Value::Sym(own(it, this)?)));
    it.getter(&p, Key::from("description"), move |it, this| Ok(own(it, this)?.text().into()));
    let f = it.native("[Symbol.toPrimitive]", 1, move |it, this, _| Ok(Value::Sym(own(it, this)?)));
    p.borrow_mut().props.put(TO_PRIMITIVE, CHANGE, f.into());
    tag(&p, "Symbol");
}

fn reflect(it: &mut Interp) {
    let r = it.object();
    it.put_global("Reflect", r.clone());
    tag(&r, "Reflect");
    it.method(&r, "get", 2, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.get")?;
        let k = it.key(&arg(a, 1))?;
        let to = a.get(2).cloned().unwrap_or(arg(a, 0));
        it.get_from(&o, k, &to)
    });
    it.method(&r, "set", 3, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.set")?;
        let k = it.key(&arg(a, 1))?;
        let to = match a.get(3) {
            Some(Value::Obj(t)) => t.clone(),
            _ => o.clone(),
        };
        // A proxy that passes on what it was asked stands before `o`.
        let to = match &to.borrow().kind {
            Kind::Proxy(t, _) if Rc::ptr_eq(t, &o) => Some(o.clone()),
            _ => None,
        }
        .unwrap_or(to.clone());
        Ok(it.put_from(&o, &to, k, arg(a, 2))?.into())
    });
    it.method(&r, "has", 2, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.has")?;
        let k = it.key(&arg(a, 1))?;
        Ok(it.has(&o, k)?.into())
    });
    it.method(&r, "deleteProperty", 2, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.deleteProperty")?;
        let k = it.key(&arg(a, 1))?;
        Ok(it.delete(&o, k)?.into())
    });
    it.method(&r, "ownKeys", 1, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.ownKeys")?;
        let l = it.own_keys(&o)?.into_iter().map(Key::value).collect();
        Ok(it.array(l))
    });
    it.method(&r, "getPrototypeOf", 1, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.getPrototypeOf")?;
        Ok(it.proto(&o)?.into())
    });
    it.method(&r, "setPrototypeOf", 2, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.setPrototypeOf")?;
        Ok(it.set_proto(&o, arg(a, 1).as_obj().cloned()).into())
    });
    it.method(&r, "apply", 3, |it, _, a| {
        let l = it.items(&arg(a, 2))?;
        it.call(&arg(a, 0), &arg(a, 1), &l)
    });
    it.method(&r, "construct", 2, |it, _, a| {
        let l = it.items(&arg(a, 1))?;
        let t = a.get(2).cloned().unwrap_or(arg(a, 0));
        it.construct(&arg(a, 0), &l, &t)
    });
    it.method(&r, "defineProperty", 3, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.defineProperty")?;
        let k = it.key(&arg(a, 1))?;
        let old = it.own(&o, k)?;
        let (f, v) = it.from_descriptor(&arg(a, 2), old)?;
        Ok(it.define(&o, k, f, v)?.into())
    });
    it.method(&r, "getOwnPropertyDescriptor", 2, |it, _, a| {
        let o = it.need_obj(&arg(a, 0), "Reflect.getOwnPropertyDescriptor")?;
        let k = it.key(&arg(a, 1))?;
        Ok(match it.own(&o, k)? {
            Some((f, v)) => it.descriptor(f, &v),
            None => Value::Undef,
        })
    });
    it.method(&r, "isExtensible", 1, |_, _, a| Ok(arg(a, 0).as_obj().is_some_and(|o| !o.borrow().closed).into()));
    it.method(&r, "preventExtensions", 1, |_, _, a| {
        if let Value::Obj(o) = arg(a, 0) {
            o.borrow_mut().closed = true;
        }
        Ok(true.into())
    });
    let proxy = |it: &mut Interp, a: &[Value]| {
        let (Value::Obj(t), Value::Obj(h)) = (arg(a, 0), arg(a, 1)) else { return Err(it.type_error("Cannot create proxy with a non-object as target or handler")) };
        Ok(make(Kind::Proxy(t, h), "Object", None))
    };
    let c = it.native("Proxy", 2, move |it, _, a| {
        it.need_new("Proxy")?;
        proxy(it, a).map(Value::Obj)
    });
    c.borrow_mut().props.put(key::PROTOTYPE, WRITE, Value::Undef);
    it.method(&c, "revocable", 2, move |it, _, a| {
        let p = proxy(it, a)?;
        let q = p.clone();
        let revoke = it.native("", 0, move |it, _, _| {
            // Whatever is asked afterwards fails.
            let h = it.object();
            for k in [key::GET, key::SET, key::HAS, key::DELETE_PROPERTY, key::OWN_KEYS, key::GET_OWN, key::DEFINE_PROPERTY, key::GET_PROTO, key::APPLY, key::CONSTRUCT] {
                let f = it.native("", 0, |it, _, _| Err(it.type_error("Cannot perform an operation on a proxy that has been revoked")));
                h.borrow_mut().props.push(k, OPEN, f.into());
            }
            if let Kind::Proxy(_, x) = &mut q.borrow_mut().kind {
                *x = h;
            }
            Ok(Value::Undef)
        });
        Ok(it.record([(Key::from("proxy"), p.into()), (Key::from("revoke"), revoke.into())]))
    });
    it.put_global("Proxy", c);
}

fn boolean(it: &mut Interp) {
    let p = it.p.boolean.clone();
    it.class("Boolean", 1, &p, |it, _, a| {
        let v = Value::Bool(arg(a, 0).truthy());
        if it.is_new() { it.to_object(&v).map(Value::Obj) } else { Ok(v) }
    });
    let own = |it: &mut Interp, v: &Value| match v {
        Value::Bool(b) => Ok(*b),
        Value::Obj(o) if matches!(o.borrow().kind, Kind::Boxed(Value::Bool(_))) => Ok(matches!(o.borrow().kind, Kind::Boxed(Value::Bool(true)))),
        _ => Err(it.type_error("this is no boolean")),
    };
    it.method(&p, "toString", 0, move |it, this, _| Ok(Value::Bool(own(it, this)?).text().into()));
    it.method(&p, "valueOf", 0, move |it, this, _| Ok(own(it, this)?.into()));
}
