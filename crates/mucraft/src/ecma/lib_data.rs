//! Map, Set, their weak kin, Promise, buffers and typed arrays.

use super::lib_core::arg;
use super::object::{MOST, R};
use super::value::*;
use super::vm::Interp;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub fn setup(it: &mut Interp) {
    maps(it);
    weak(it);
    promise(it);
    buffers(it);
}

fn tag(o: &ObjRc, name: &str) {
    o.borrow_mut().props.put(TO_STRING_TAG, CHANGE, name.into());
}

/// Looks at the entries of a map or a set.
fn data<T>(it: &mut Interp, v: &Value, set: bool, f: impl FnOnce(&mut MapData) -> T) -> R<T> {
    if let Value::Obj(o) = v {
        match &mut o.borrow_mut().kind {
            Kind::Map(m) if !set => return Ok(f(m)),
            Kind::Set(m) if set => return Ok(f(m)),
            _ => {}
        }
    }
    let t = v.text();
    Err(it.type_error(&format!("Method {}.prototype called on incompatible receiver {t}", if set { "Set" } else { "Map" })))
}

fn maps(it: &mut Interp) {
    for set in [false, true] {
        let (name, p) = if set { ("Set", it.p.set.clone()) } else { ("Map", it.p.map.clone()) };
        let proto = p.clone();
        let c = it.class(name, 0, &p, move |it, _, a| {
            it.need_new(name)?;
            let o = make(if set { Kind::Set(MapData::default()) } else { Kind::Map(MapData::default()) }, name, Some(proto.clone()));
            let v = Value::Obj(o);
            if !arg(a, 0).is_nullish() {
                it.each(&arg(a, 0), |it, e| {
                    let (k, x) = if set { (e, Value::Undef) } else { (it.elem(&e, &0.0.into())?, it.elem(&e, &1.0.into())?) };
                    data(it, &v, set, |m| m.set(k, x))?;
                    Ok(true)
                })?;
            }
            Ok(v)
        });
        it.getter(&c, SPECIES, |_, this| Ok(this.clone()));
        tag(&p, name);
        it.getter(&p, Key::from("size"), move |it, this| Ok(data(it, this, set, |m| m.len())?.into()));
        it.method(&p, "has", 1, move |it, this, a| Ok(data(it, this, set, |m| m.has(&arg(a, 0)))?.into()));
        it.method(&p, "delete", 1, move |it, this, a| Ok(data(it, this, set, |m| m.delete(&arg(a, 0)))?.into()));
        it.method(&p, "clear", 0, move |it, this, _| data(it, this, set, |m| m.clear()).map(|_| Value::Undef));
        it.method(&p, "forEach", 1, move |it, this, a| {
            let mut i = 0;
            loop {
                let e = data(it, this, set, |m| {
                    while matches!(m.list.get(i), Some((Value::Hole, _))) {
                        i += 1;
                    }
                    m.list.get(i).cloned()
                })?;
                let Some((k, v)) = e else { return Ok(Value::Undef) };
                i += 1;
                let v = if set { k.clone() } else { v };
                it.call(&arg(a, 0), &arg(a, 1), &[v, k, this.clone()])?;
            }
        });
        if set {
            it.method(&p, "add", 1, |it, this, a| data(it, this, true, |m| m.set(arg(a, 0), Value::Undef)).map(|_| this.clone()));
        } else {
            it.method(&p, "get", 1, |it, this, a| data(it, this, false, |m| m.get(&arg(a, 0)).cloned().unwrap_or_default()));
            it.method(&p, "set", 2, |it, this, a| data(it, this, false, |m| m.set(arg(a, 0), arg(a, 1))).map(|_| this.clone()));
        }
        let walk = |part: Part| {
            move |it: &mut Interp, this: &Value, _: &[Value]| {
                data(it, this, set, |_| ())?;
                let Value::Obj(o) = this else { return Ok(Value::Undef) };
                Ok(it.walker(Walk::Map(o.clone(), 0, part)))
            }
        };
        it.method(&p, "entries", 0, walk(Part::Both));
        it.method(&p, "values", 0, walk(Part::Values));
        it.method(&p, "keys", 0, walk(if set { Part::Values } else { Part::Keys }));
        let main = p.borrow().props.get(Key::from(if set { "values" } else { "entries" })).map(|x| x.1.clone());
        p.borrow_mut().props.put(ITERATOR, QUIET, main.unwrap_or_default());
        if !set {
            it.method(&c, "groupBy", 2, |it, _, a| {
                let mut m = MapData::default();
                let mut n = 0;
                it.each(&arg(a, 0), |it, v| {
                    let k = it.call(&arg(a, 1), &Value::Undef, &[v.clone(), n.into()])?;
                    n += 1;
                    match m.get(&k) {
                        Some(Value::Obj(l)) => if let Kind::Array(l) = &mut l.borrow_mut().kind { l.push(v) },
                        _ => {
                            let l = it.array(vec![v]);
                            m.set(k, l);
                        }
                    }
                    Ok(true)
                })?;
                Ok(make(Kind::Map(m), "Map", Some(it.p.map.clone())).into())
            });
        }
    }
    // What two sets have together.
    let p = it.p.set.clone();
    let keys = |it: &mut Interp, v: &Value| -> R<Vec<Value>> { data(it, v, true, |m| m.live().map(|e| e.0.clone()).collect()) };
    let other = |it: &mut Interp, v: &Value| -> R<Vec<Value>> {
        let f = it.get(v, Key::from("keys"))?;
        let i = it.call(&f, v, &[])?;
        let (i, next) = it.iter_of(i)?;
        let mut l = Vec::new();
        while let Some(x) = it.iter_next(&i, &next)? {
            l.push(x);
        }
        Ok(l)
    };
    for (n, how) in [("union", 0), ("intersection", 1), ("difference", 2), ("symmetricDifference", 3), ("isSubsetOf", 4), ("isSupersetOf", 5), ("isDisjointFrom", 6)] {
        it.method(&p, n, 1, move |it, this, a| {
            let (x, y) = (keys(it, this)?, other(it, &arg(a, 0))?);
            let set = |l: &[Value]| {
                let mut m = MapData::default();
                l.iter().for_each(|v| m.set(v.clone(), Value::Undef));
                m
            };
            let (sx, sy) = (set(&x), set(&y));
            let l: Vec<Value> = match how {
                0 => x.iter().chain(&y).cloned().collect(),
                1 => x.iter().filter(|v| sy.has(v)).cloned().collect(),
                2 => x.iter().filter(|v| !sy.has(v)).cloned().collect(),
                3 => x.iter().filter(|v| !sy.has(v)).chain(y.iter().filter(|v| !sx.has(v))).cloned().collect(),
                4 => return Ok(x.iter().all(|v| sy.has(v)).into()),
                5 => return Ok(y.iter().all(|v| sx.has(v)).into()),
                _ => return Ok((!x.iter().any(|v| sy.has(v))).into()),
            };
            Ok(make(Kind::Set(set(&l)), "Set", Some(it.p.set.clone())).into())
        });
    }
}

/// Weak maps hold on to their keys here: scripts cannot tell, and all go
/// with the machine.
fn weak(it: &mut Interp) {
    for set in [false, true] {
        let name = if set { "WeakSet" } else { "WeakMap" };
        let p = it.object();
        let proto = p.clone();
        it.class(name, 0, &p, move |it, _, a| {
            it.need_new(name)?;
            let v = Value::Obj(make(Kind::Own(Rc::new(RefCell::new(MapData::default()))), name, Some(proto.clone())));
            if !arg(a, 0).is_nullish() {
                it.each(&arg(a, 0), |it, e| {
                    let (k, x) = if set { (e, Value::Undef) } else { (it.elem(&e, &0.0.into())?, it.elem(&e, &1.0.into())?) };
                    own(it, &v)?.borrow_mut().set(k, x);
                    Ok(true)
                })?;
            }
            Ok(v)
        });
        fn own(it: &mut Interp, v: &Value) -> R<Rc<RefCell<MapData>>> {
            let m = v.as_obj().and_then(|o| if let Kind::Own(d) = &o.borrow().kind { d.clone().downcast::<RefCell<MapData>>().ok() } else { None });
            m.ok_or_else(|| it.type_error("Method called on incompatible receiver"))
        }
        tag(&p, name);
        it.method(&p, "has", 1, |it, this, a| Ok(own(it, this)?.borrow().has(&arg(a, 0)).into()));
        it.method(&p, "delete", 1, |it, this, a| Ok(own(it, this)?.borrow_mut().delete(&arg(a, 0)).into()));
        let key = |it: &mut Interp, v: &Value, what: &str| if matches!(v, Value::Obj(_) | Value::Sym(_)) { Ok(()) } else { Err(it.type_error(&format!("Invalid value used {what}"))) };
        if set {
            it.method(&p, "add", 1, move |it, this, a| {
                key(it, &arg(a, 0), "in weak set")?;
                own(it, this)?.borrow_mut().set(arg(a, 0), Value::Undef);
                Ok(this.clone())
            });
        } else {
            it.method(&p, "get", 1, |it, this, a| Ok(own(it, this)?.borrow().get(&arg(a, 0)).cloned().unwrap_or_default()));
            it.method(&p, "set", 2, move |it, this, a| {
                key(it, &arg(a, 0), "as weak map key")?;
                own(it, this)?.borrow_mut().set(arg(a, 0), arg(a, 1));
                Ok(this.clone())
            });
        }
    }
    let p = it.object();
    let proto = p.clone();
    tag(&p, "WeakRef");
    it.class("WeakRef", 1, &p, move |it, _, a| {
        it.need_new("WeakRef")?;
        Ok(make(Kind::Own(Rc::new(arg(a, 0))), "WeakRef", Some(proto.clone())).into())
    });
    it.method(&p, "deref", 0, |_, this, _| Ok(this.as_obj().and_then(|o| if let Kind::Own(d) = &o.borrow().kind { d.downcast_ref::<Value>().cloned() } else { None }).unwrap_or_default()));
    let p = it.object();
    let proto = p.clone();
    tag(&p, "FinalizationRegistry");
    it.class("FinalizationRegistry", 1, &p, move |_, _, _| Ok(make(Kind::Plain, "FinalizationRegistry", Some(proto.clone())).into()));
    it.method(&p, "register", 2, |_, _, _| Ok(Value::Undef));
    it.method(&p, "unregister", 1, |_, _, _| Ok(false.into()));
}

// ---------------------------------------------------------------------------
// Promises

impl Interp {
    /// A promise of the class `c`, and what settles it.
    fn new_promise(&mut self, c: &Value) -> R<(Value, Value, Value)> {
        let plain = matches!(c, Value::Obj(o) if matches!(o.borrow().kind, Kind::Native(_))) || c.is_undef();
        if plain {
            let p = self.promise();
            let (a, b) = self.settlers(&p);
            return Ok((p.into(), a, b));
        }
        let got: Rc<RefCell<(Value, Value)>> = Default::default();
        let g = got.clone();
        let f = self.native("", 2, move |_, _, a| {
            *g.borrow_mut() = (arg(a, 0), arg(a, 1));
            Ok(Value::Undef)
        });
        let p = self.construct(c, &[f.into()], c)?;
        let (a, b) = got.borrow().clone();
        Ok((p, a, b))
    }

    fn is_promise(v: &Value) -> bool {
        matches!(v, Value::Obj(o) if matches!(o.borrow().kind, Kind::Promise(_)))
    }
}

fn promise(it: &mut Interp) {
    let p = it.p.promise.clone();
    tag(&p, "Promise");
    let c = it.class("Promise", 1, &p, |it, _, a| {
        if !it.is_new() {
            return Err(it.type_error("Promise constructor cannot be invoked without 'new'"));
        }
        let f = arg(a, 0);
        if !f.is_callable() {
            return Err(it.type_error(&format!("Promise resolver {} is not a function", f.text())));
        }
        let p = it.promise();
        let (yes, no) = it.settlers(&p);
        if let Err(e) = it.call(&f, &Value::Undef, &[yes, no.clone()]) {
            if it.stopped {
                return Err(e);
            }
            it.call(&no, &Value::Undef, &[e])?;
        }
        Ok(p.into())
    });
    it.getter(&c, SPECIES, |_, this| Ok(this.clone()));
    it.method(&p, "then", 2, |it, this, a| {
        let Value::Obj(o) = this else { return Err(it.type_error("Promise.prototype.then called on incompatible receiver")) };
        if !Interp::is_promise(this) {
            return Err(it.type_error("Promise.prototype.then called on incompatible receiver"));
        }
        // One of a class of its own answers with that class.
        let own = !matches!(&o.borrow().proto, Some(p) if Rc::ptr_eq(p, &it.p.promise));
        let next = it.promise();
        it.then(o, Then::Call(arg(a, 0), arg(a, 1), Some(next.clone())));
        if own {
            next.borrow_mut().proto = o.borrow().proto.clone();
        }
        Ok(next.into())
    });
    it.method(&p, "catch", 1, |it, this, a| {
        let f = it.get(this, key::THEN)?;
        it.call(&f, this, &[Value::Undef, arg(a, 0)])
    });
    it.method(&p, "finally", 1, |it, this, a| {
        let f = arg(a, 0);
        let then = it.get(this, key::THEN)?;
        if !f.is_callable() {
            return it.call(&then, this, &[f.clone(), f]);
        }
        let after = |it: &mut Interp, f: Value, ok: bool| {
            it.native("", 1, move |it, _, a| {
                let r = it.call(&f, &Value::Undef, &[])?;
                let p = it.promise_of(r);
                let v = arg(a, 0);
                let g = it.native("", 0, move |_, _, _| if ok { Ok(v.clone()) } else { Err(v.clone()) });
                let next = it.promise();
                it.then(&p, Then::Call(g.into(), Value::Undef, Some(next.clone())));
                Ok(next.into())
            })
        };
        let (x, y) = (after(it, f.clone(), true), after(it, f, false));
        it.call(&then, this, &[x.into(), y.into()])
    });
    it.method(&c, "resolve", 1, |it, this, a| {
        let v = arg(a, 0);
        if Interp::is_promise(&v) && same(&it.get(&v, key::CONSTRUCTOR)?, this) {
            return Ok(v);
        }
        let (p, yes, _) = it.new_promise(this)?;
        it.call(&yes, &Value::Undef, &[v])?;
        Ok(p)
    });
    it.method(&c, "reject", 1, |it, this, a| {
        let (p, _, no) = it.new_promise(this)?;
        it.call(&no, &Value::Undef, &[arg(a, 0)])?;
        Ok(p)
    });
    it.method(&c, "withResolvers", 0, |it, this, _| {
        let (p, yes, no) = it.new_promise(this)?;
        Ok(it.record([(Key::from("promise"), p), (key::RESOLVE, yes), (Key::from("reject"), no)]))
    });
    it.method(&c, "try", 1, |it, this, a| {
        let (p, yes, no) = it.new_promise(this)?;
        match it.call(&arg(a, 0), &Value::Undef, a.get(1..).unwrap_or(&[])) {
            Ok(v) => it.call(&yes, &Value::Undef, &[v])?,
            Err(e) => it.call(&no, &Value::Undef, &[e])?,
        };
        Ok(p)
    });
    // 0 all, 1 all of them however they end, 2 the first good one, 3 the
    // first one.
    for (n, how) in [("all", 0), ("allSettled", 1), ("any", 2), ("race", 3)] {
        it.method(&c, n, 1, move |it, this, a| {
            let (p, yes, no) = it.new_promise(this)?;
            let l = match it.list(&arg(a, 0)) {
                Ok(l) => l,
                Err(e) => {
                    it.call(&no, &Value::Undef, &[e])?;
                    return Ok(p);
                }
            };
            let got = Rc::new(RefCell::new(vec![Value::Undef; l.len()]));
            let left = Rc::new(Cell::new(l.len()));
            let end = {
                let (yes, no, got) = (yes.clone(), no.clone(), got.clone());
                Rc::new(move |it: &mut Interp| {
                    let l = it.array(got.borrow().clone());
                    if how == 2 {
                        let e = it.error("AggregateError", "All promises were rejected");
                        if let Value::Obj(o) = &e {
                            o.borrow_mut().props.put(key::ERRORS, QUIET, l);
                        }
                        it.call(&no, &Value::Undef, &[e])
                    } else {
                        it.call(&yes, &Value::Undef, &[l])
                    }
                })
            };
            if l.is_empty() && how != 3 {
                end(it)?;
                return Ok(p);
            }
            let resolve = it.get(this, key::RESOLVE)?;
            for (i, v) in l.into_iter().enumerate() {
                let q = it.call(&resolve, this, &[v])?;
                let keep = |ok: bool| {
                    let (got, left, end, done) = (got.clone(), left.clone(), end.clone(), Cell::new(false));
                    move |it: &mut Interp, _: &Value, a: &[Value]| {
                        if done.replace(true) {
                            return Ok(Value::Undef);
                        }
                        let v = match (how, ok) {
                            (1, true) => it.record([(Key::from("status"), "fulfilled".into()), (key::VALUE, arg(a, 0))]),
                            (1, false) => it.record([(Key::from("status"), "rejected".into()), (Key::from("reason"), arg(a, 0))]),
                            _ => arg(a, 0),
                        };
                        got.borrow_mut()[i] = v;
                        left.set(left.get() - 1);
                        if left.get() == 0 {
                            end(it)?;
                        }
                        Ok(Value::Undef)
                    }
                };
                let x: Value = if how < 2 { it.native("", 1, keep(true)).into() } else { yes.clone() };
                let y: Value = if how == 1 || how == 2 { it.native("", 1, keep(false)).into() } else { no.clone() };
                let then = it.get(&q, key::THEN)?;
                it.call(&then, &q, &[x, y])?;
            }
            Ok(p)
        });
    }
    let g = it.global.clone();
    it.method(&g, "queueMicrotask", 1, |it, _, a| {
        it.jobs.push_back(super::vm::Job::Call(arg(a, 0), Vec::new()));
        Ok(Value::Undef)
    });
}

// ---------------------------------------------------------------------------
// Buffers

const KINDS: [(&str, Elem); 11] = [
    ("Int8Array", Elem::I8),
    ("Uint8Array", Elem::U8),
    ("Uint8ClampedArray", Elem::Clamped),
    ("Int16Array", Elem::I16),
    ("Uint16Array", Elem::U16),
    ("Int32Array", Elem::I32),
    ("Uint32Array", Elem::U32),
    ("Float32Array", Elem::F32),
    ("Float64Array", Elem::F64),
    ("BigInt64Array", Elem::I64),
    ("BigUint64Array", Elem::U64),
];

thread_local! {
    static BUFFERS: RefCell<Vec<(usize, ObjRc)>> = const { RefCell::new(Vec::new()) };
}

impl Interp {
    /// A typed array with these values.
    pub fn typed(&mut self, e: Elem, l: &[Value]) -> R {
        let mut b = vec![0; l.len() * e.size()];
        for (i, v) in l.iter().enumerate() {
            let v = if let Value::Num(_) | Value::BigInt(_) = v { v.clone() } else { self.numeric(v)? };
            e.write(&mut b[i * e.size()..], &v);
        }
        Ok(self.typed_on(Rc::new(RefCell::new(b)), 0, l.len(), e))
    }

    pub fn typed_on(&mut self, b: Buffer, at: usize, n: usize, e: Elem) -> Value {
        let i = KINDS.iter().position(|k| k.1 == e).unwrap_or(1);
        let c = self.global.borrow().props.get(Key::from(KINDS[i].0)).map(|c| c.1.clone()).unwrap_or_default();
        let p = c.as_obj().and_then(|c| c.borrow().props.get(key::PROTOTYPE).and_then(|p| p.1.as_obj().cloned()));
        make(Kind::Typed(b, at, n, e), KINDS[i].0, p).into()
    }

    pub fn buffer(&mut self, b: Buffer) -> Value {
        let c = self.global.borrow().props.get(Key::from("ArrayBuffer")).map(|c| c.1.clone()).unwrap_or_default();
        let p = c.as_obj().and_then(|c| c.borrow().props.get(key::PROTOTYPE).and_then(|p| p.1.as_obj().cloned()));
        make(Kind::Buffer(b), "ArrayBuffer", p).into()
    }

    /// The bytes that a buffer or something on one has.
    pub fn bytes_of(v: &Value) -> Option<Vec<u8>> {
        let o = v.as_obj()?.borrow();
        match &o.kind {
            Kind::Buffer(b) => Some(b.borrow().clone()),
            Kind::Typed(b, at, n, e) => b.borrow().get(*at..at + n * e.size()).map(<[u8]>::to_vec),
            Kind::View(b, at, n) => b.borrow().get(*at..at + n).map(<[u8]>::to_vec),
            _ => None,
        }
    }
}

fn buffer_of(v: &Value) -> Option<Buffer> {
    match &v.as_obj()?.borrow().kind {
        Kind::Buffer(b) | Kind::Typed(b, ..) | Kind::View(b, ..) => Some(b.clone()),
        _ => None,
    }
}

fn buffers(it: &mut Interp) {
    let p = it.object();
    let c = it.class("ArrayBuffer", 1, &p, |it, _, a| {
        it.need_new("ArrayBuffer")?;
        let n = it.to_int(&arg(a, 0))?;
        if n < 0.0 || n > (1u64 << 31) as f64 {
            return Err(it.error("RangeError", "Array buffer allocation failed"));
        }
        Ok(it.buffer(Rc::new(RefCell::new(vec![0; n as usize]))))
    });
    tag(&p, "ArrayBuffer");
    it.method(&c, "isView", 1, |_, _, a| Ok(matches!(arg(a, 0), Value::Obj(o) if matches!(o.borrow().kind, Kind::Typed(..) | Kind::View(..))).into()));
    it.getter(&p, Key::from("byteLength"), |_, this| Ok(buffer_of(this).map_or(0, |b| b.borrow().len()).into()));
    it.method(&p, "slice", 2, |it, this, a| {
        let b = buffer_of(this).unwrap_or_default();
        let n = b.borrow().len();
        let (x, y) = (it.place(a.first(), n, 0)?, it.place(a.get(1), n, n)?);
        let v = b.borrow()[x..y.max(x)].to_vec();
        Ok(it.buffer(Rc::new(RefCell::new(v))))
    });

    // What all typed arrays have.
    let base = it.object();
    let all = it.native("TypedArray", 0, |it, _, _| Err(it.type_error("Abstract class TypedArray not directly constructable")));
    all.borrow_mut().props.put(key::PROTOTYPE, 0, base.clone().into());
    base.borrow_mut().props.put(key::CONSTRUCTOR, QUIET, all.clone().into());
    let arrays = it.p.array.clone();
    for n in ["at", "copyWithin", "entries", "every", "fill", "filter", "find", "findIndex", "findLast", "findLastIndex", "forEach", "includes", "indexOf", "join", "keys", "lastIndexOf", "map", "reduce", "reduceRight", "reverse", "slice", "some", "sort", "toLocaleString", "toReversed", "toSorted", "toString", "values", "with"] {
        let f = arrays.borrow().props.get(Key::from(n)).map(|p| p.1.clone());
        base.borrow_mut().props.put(Key::from(n), QUIET, f.unwrap_or_default());
    }
    let v = it.p.array_values.clone();
    base.borrow_mut().props.put(ITERATOR, QUIET, v.into());
    let own = |v: &Value| if let Kind::Typed(b, at, n, e) = &v.as_obj()?.borrow().kind { Some((b.clone(), *at, *n, *e)) } else { None };
    it.getter(&base, key::LENGTH, move |_, this| Ok(own(this).map_or(0, |t| t.2).into()));
    it.getter(&base, Key::from("byteLength"), move |_, this| Ok(own(this).map_or(0, |t| t.2 * t.3.size()).into()));
    it.getter(&base, Key::from("byteOffset"), move |_, this| Ok(own(this).map_or(0, |t| t.1).into()));
    it.getter(&base, Key::from("buffer"), move |it, this| {
        let Some((b, ..)) = own(this) else { return Ok(Value::Undef) };
        // The same object each time.
        let at = Rc::as_ptr(&b) as *const u8 as usize;
        if let Some(o) = BUFFERS.with_borrow(|l| l.iter().find(|x| x.0 == at).map(|x| x.1.clone())) {
            if matches!(&o.borrow().kind, Kind::Buffer(x) if Rc::ptr_eq(x, &b)) {
                return Ok(o.into());
            }
        }
        let v = it.buffer(b);
        if let Value::Obj(o) = &v {
            BUFFERS.with_borrow_mut(|l| {
                l.retain(|x| x.0 != at && matches!(x.1.borrow().kind, Kind::Buffer(_)));
                l.push((at, o.clone()));
            });
        }
        Ok(v)
    });
    it.getter(&base, TO_STRING_TAG, move |_, this| Ok(own(this).and_then(|t| KINDS.iter().find(|k| k.1 == t.3)).map_or(Value::Undef, |k| k.0.into())));
    it.method(&base, "set", 1, move |it, this, a| {
        let l = it.items(&arg(a, 0))?;
        let at = it.to_int(&arg(a, 1))? as usize;
        let Some((b, from, n, e)) = own(this) else { return Ok(Value::Undef) };
        if at + l.len() > n {
            return Err(it.error("RangeError", "offset is out of bounds"));
        }
        for (i, v) in l.iter().enumerate() {
            let v = if let Value::Num(_) | Value::BigInt(_) = v { v.clone() } else { it.numeric(v)? };
            e.write(&mut b.borrow_mut()[from + (at + i) * e.size()..], &v);
        }
        Ok(Value::Undef)
    });
    it.method(&base, "subarray", 2, move |it, this, a| {
        let Some((b, from, n, e)) = own(this) else { return Ok(Value::Undef) };
        let (x, y) = (it.place(a.first(), n, 0)?, it.place(a.get(1), n, n)?);
        Ok(it.typed_on(b, from + x * e.size(), y.saturating_sub(x), e))
    });
    for (name, e) in KINDS {
        let p = make(Kind::Plain, "Object", Some(base.clone()));
        let c = it.class(name, 3, &p, move |it, _, a| {
            it.need_new(name)?;
            match arg(a, 0) {
                v @ Value::Obj(_) => {
                    if matches!(&v, Value::Obj(o) if matches!(o.borrow().kind, Kind::Buffer(_))) {
                        let b = buffer_of(&v).unwrap_or_default();
                        let at = it.to_int(&arg(a, 1))?.max(0.0) as usize;
                        let have = b.borrow().len();
                        let n = if arg(a, 2).is_undef() { have.saturating_sub(at) / e.size() } else { it.to_int(&arg(a, 2))?.max(0.0) as usize };
                        if at % e.size() != 0 || at + n * e.size() > have {
                            return Err(it.error("RangeError", &format!("Invalid typed array length: {n}")));
                        }
                        return Ok(it.typed_on(b, at, n, e));
                    }
                    let l = if it.get(&v, ITERATOR)?.is_nullish() { it.items(&v)? } else { it.list(&v)? };
                    it.typed(e, &l)
                }
                v => {
                    let n = it.to_int(&v)?;
                    if n < 0.0 || n as usize > MOST * 8 {
                        return Err(it.error("RangeError", &format!("Invalid typed array length: {n}")));
                    }
                    Ok(it.typed_on(Rc::new(RefCell::new(vec![0; n as usize * e.size()])), 0, n as usize, e))
                }
            }
        });
        c.borrow_mut().proto = Some(all.clone());
        for o in [&c, &p] {
            o.borrow_mut().props.put(Key::from("BYTES_PER_ELEMENT"), 0, e.size().into());
        }
        it.method(&c, "of", 0, move |it, _, a| it.typed(e, a));
        it.method(&c, "from", 1, move |it, _, a| {
            let mut l = if it.get(&arg(a, 0), ITERATOR)?.is_nullish() { it.items(&arg(a, 0))? } else { it.list(&arg(a, 0))? };
            if arg(a, 1).is_callable() {
                l = l.into_iter().enumerate().map(|(i, v)| it.call(&arg(a, 1), &Value::Undef, &[v, i.into()])).collect::<R<_>>()?;
            }
            it.typed(e, &l)
        });
    }

    let p = it.object();
    tag(&p, "DataView");
    let proto = p.clone();
    it.class("DataView", 1, &p, move |it, _, a| {
        it.need_new("DataView")?;
        let Some(b) = buffer_of(&arg(a, 0)) else { return Err(it.type_error("First argument to DataView constructor must be an ArrayBuffer")) };
        let at = it.to_int(&arg(a, 1))?.max(0.0) as usize;
        let have = b.borrow().len();
        let n = if arg(a, 2).is_undef() { have.saturating_sub(at) } else { it.to_int(&arg(a, 2))? as usize };
        if at + n > have {
            return Err(it.error("RangeError", "Start offset is outside the bounds of the buffer"));
        }
        Ok(make(Kind::View(b, at, n), "DataView", Some(proto.clone())).into())
    });
    let view = |v: &Value| if let Kind::View(b, at, n) = &v.as_obj()?.borrow().kind { Some((b.clone(), *at, *n)) } else { None };
    it.getter(&p, Key::from("byteLength"), move |_, this| Ok(view(this).map_or(0, |v| v.2).into()));
    it.getter(&p, Key::from("byteOffset"), move |_, this| Ok(view(this).map_or(0, |v| v.1).into()));
    it.getter(&p, Key::from("buffer"), move |it, this| Ok(view(this).map_or(Value::Undef, |v| it.buffer(v.0))));
    for (name, e) in KINDS.iter().filter(|k| k.1 != Elem::Clamped) {
        let (n, e) = (name.trim_end_matches("Array"), *e);
        it.method(&p, &format!("get{n}"), 1, move |it, this, a| {
            let (b, at, n) = view(this).unwrap_or_default();
            let i = it.to_int(&arg(a, 0))?.max(0.0) as usize;
            if i + e.size() > n {
                return Err(it.error("RangeError", "Offset is outside the bounds of the DataView"));
            }
            let mut x = b.borrow()[at + i..at + i + e.size()].to_vec();
            if !arg(a, 1).truthy() {
                x.reverse();
            }
            Ok(e.read(&x))
        });
        it.method(&p, &format!("set{n}"), 2, move |it, this, a| {
            let (b, at, n) = view(this).unwrap_or_default();
            let i = it.to_int(&arg(a, 0))?.max(0.0) as usize;
            if i + e.size() > n {
                return Err(it.error("RangeError", "Offset is outside the bounds of the DataView"));
            }
            let v = it.numeric(&arg(a, 1))?;
            let mut x = vec![0; e.size()];
            e.write(&mut x, &v);
            if !arg(a, 2).truthy() {
                x.reverse();
            }
            b.borrow_mut()[at + i..at + i + e.size()].copy_from_slice(&x);
            Ok(Value::Undef)
        });
    }
}
