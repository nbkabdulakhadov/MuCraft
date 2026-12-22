//! What can be done with values and objects, as the language says.

use super::value::*;
use super::vm::Interp;
use crate::js::bigint::BigInt;
use std::rc::Rc;

pub type R<T = Value> = Result<T, Value>;

/// What is found under a name.
enum Found {
    Value(Value),
    Getter(Value),
    Nothing,
    /// An object that has to be asked in its own way.
    Ask(ObjRc),
}

/// Looks along the chain, as far as nothing has to be asked.
fn look(o: &ObjRc, k: Key) -> Found {
    let b = o.borrow();
    match &b.kind {
        Kind::Array(a) => match k.as_index() {
            Some(i) => match a.get(i) {
                None | Some(Value::Hole) => {}
                Some(Value::Pair(p)) => return Found::Getter(p.0.clone()),
                Some(v) => return Found::Value(v.clone()),
            },
            None if k == key::LENGTH => return Found::Value(a.len().into()),
            None => {}
        },
        Kind::Proxy(..) | Kind::Host(_) => return Found::Ask(o.clone()),
        Kind::Typed(d, at, n, e) => {
            if let Some(i) = k.as_index() {
                let d = d.borrow();
                let from = at + i * e.size();
                return Found::Value(if i < *n && from + e.size() <= d.len() { e.read(&d[from..]) } else { Value::Undef });
            }
        }
        Kind::Boxed(Value::Str(s)) => {
            if let Some(v) = in_text(s, k) {
                return Found::Value(v);
            }
        }
        _ => {}
    }
    if b.lazy && matches!(k, key::NAME | key::LENGTH | key::PROTOTYPE) {
        return Found::Ask(o.clone());
    }
    match b.props.get(k) {
        Some((_, Value::Pair(p))) => Found::Getter(p.0.clone()),
        Some((_, v)) => Found::Value(v.clone()),
        None => match &b.proto {
            Some(p) => look(p, k),
            None => Found::Nothing,
        },
    }
}

/// The length of a text, or one of its characters.
fn in_text(s: &Str, k: Key) -> Option<Value> {
    if k == key::LENGTH {
        return Some(s.len16().into());
    }
    let i = k.as_index()?;
    (i < s.len16()).then(|| Value::Str(s.cut(i, i + 1)))
}

/// The name of a private member.
pub fn is_private(k: Key) -> bool {
    k.is_symbol() && k.text().starts_with('#')
}

impl Interp {
    pub fn proto_of(&self, v: &Value) -> Option<ObjRc> {
        Some(match v {
            Value::Obj(o) => return o.borrow().proto.clone(),
            Value::Str(_) => self.p.string.clone(),
            Value::Num(_) => self.p.number.clone(),
            Value::Bool(_) => self.p.boolean.clone(),
            Value::Sym(_) => self.p.symbol.clone(),
            Value::BigInt(_) => self.p.bigint.clone(),
            _ => return None,
        })
    }

    #[inline]
    pub fn get(&mut self, o: &Value, k: Key) -> R {
        match o {
            Value::Obj(r) => self.get_from(r, k, o),
            Value::Str(s) => match in_text(s, k) {
                Some(v) => Ok(v),
                None => self.get_from(&self.p.string.clone(), k, o),
            },
            v => match self.proto_of(v) {
                Some(p) => self.get_from(&p, k, o),
                None => Err(self.type_error(&format!("Cannot read properties of {} (reading '{}')", v.text(), k.text()))),
            },
        }
    }

    pub fn get_from(&mut self, o: &ObjRc, k: Key, this: &Value) -> R {
        match look(o, k) {
            Found::Value(v) => Ok(v),
            Found::Nothing => Ok(Value::Undef),
            Found::Getter(g) => if g.is_undef() { Ok(g) } else { self.call(&g, this, &[]) },
            Found::Ask(o) => Ok(self.ask(&o, k, this)?.unwrap_or_default()),
        }
    }

    /// The value, or nothing when there is no such property.
    pub fn find(&mut self, o: &ObjRc, k: Key, this: &Value) -> R<Option<Value>> {
        match look(o, k) {
            Found::Value(v) => Ok(Some(v)),
            Found::Nothing => Ok(None),
            Found::Getter(g) => if g.is_undef() { Ok(Some(g)) } else { self.call(&g, this, &[]).map(Some) },
            Found::Ask(o) => self.ask(&o, k, this),
        }
    }

    fn ask(&mut self, o: &ObjRc, k: Key, this: &Value) -> R<Option<Value>> {
        enum What {
            Proxy(ObjRc, ObjRc),
            Host(Rc<dyn Host>),
            Fill,
        }
        let w = match &o.borrow().kind {
            Kind::Proxy(t, h) => What::Proxy(t.clone(), h.clone()),
            Kind::Host(h) => What::Host(h.clone()),
            _ => What::Fill,
        };
        match w {
            What::Proxy(t, h) => match self.trap(&h, key::GET)? {
                Some(f) => self.call(&f, &Value::Obj(h), &[t.into(), k.value(), this.clone()]).map(Some),
                None => self.find(&t, k, this),
            },
            What::Host(h) => {
                if let Some(v) = h.get(self, this, k)? {
                    return Ok(Some(v));
                }
                let own = o.borrow().props.get(k).map(|p| p.1.clone());
                match own {
                    Some(Value::Pair(p)) => self.call(&p.0, this, &[]).map(Some),
                    Some(v) => Ok(Some(v)),
                    None => {
                        let p = o.borrow().proto.clone();
                        match p {
                            Some(p) => self.find(&p, k, this),
                            None => Ok(None),
                        }
                    }
                }
            }
            What::Fill => {
                self.fill(o);
                self.find(o, k, this)
            }
        }
    }

    /// What a proxy's handler has for something.
    pub fn trap(&mut self, h: &ObjRc, k: Key) -> R<Option<Value>> {
        let f = self.get(&Value::Obj(h.clone()), k)?;
        Ok((!f.is_nullish()).then_some(f))
    }

    /// Makes the name, the length and the prototype of a function.
    pub fn fill(&mut self, o: &ObjRc) {
        if !o.borrow().lazy {
            return;
        }
        o.borrow_mut().lazy = false;
        let c = if let Kind::Func(c) = &o.borrow().kind { c.clone() } else { return };
        let code = &c.code;
        let proto = if code.generator {
            let p = if code.is_async { &self.p.async_generator } else { &self.p.generator };
            Some(make(Kind::Plain, "Object", Some(p.clone())))
        } else if !code.arrow && !code.method && !code.is_async {
            let p = self.object();
            p.borrow_mut().props.push(key::CONSTRUCTOR, QUIET, o.clone().into());
            Some(p)
        } else {
            None
        };
        let mut b = o.borrow_mut();
        for (k, flags, v) in [(key::LENGTH, CHANGE, Some(Value::Num(code.length as f64))), (key::NAME, CHANGE, Some(name_text(code.name))), (key::PROTOTYPE, WRITE, proto.map(Value::Obj))] {
            if let Some(v) = v.filter(|_| b.props.get(k).is_none()) {
                b.props.push(k, flags, v);
            }
        }
    }

    pub fn has(&mut self, o: &ObjRc, k: Key) -> R<bool> {
        let mut at = o.clone();
        loop {
            let proxy = if let Kind::Proxy(t, h) = &at.borrow().kind { Some((t.clone(), h.clone())) } else { None };
            if let Some((t, h)) = proxy {
                return match self.trap(&h, key::HAS)? {
                    Some(f) => Ok(self.call(&f, &h.into(), &[t.into(), k.value()])?.truthy()),
                    None => self.has(&t, k),
                };
            }
            if self.own(&at, k)?.is_some() {
                return Ok(true);
            }
            let next = at.borrow().proto.clone();
            match next {
                Some(p) => at = p,
                None => return Ok(false),
            }
        }
    }

    /// A property of the object itself: how it may be used, and its value,
    /// which may be a [`Value::Pair`].
    pub fn own(&mut self, o: &ObjRc, k: Key) -> R<Option<(u8, Value)>> {
        self.fill(o);
        let b = o.borrow();
        let fixed = |f: u8| if b.frozen { f & LIST } else { f };
        match &b.kind {
            Kind::Array(a) => match k.as_index() {
                Some(i) => return Ok(a.get(i).filter(|v| !matches!(v, Value::Hole)).map(|v| (fixed(OPEN), v.clone()))),
                None if k == key::LENGTH => return Ok(Some((fixed(WRITE), a.len().into()))),
                None => {}
            },
            Kind::Typed(..) if k.as_index().is_some() => {
                drop(b);
                return Ok(match look(o, k) {
                    Found::Value(v) if !v.is_undef() => Some((OPEN, v)),
                    _ => None,
                });
            }
            Kind::Boxed(Value::Str(s)) => {
                if let Some(v) = in_text(s, k) {
                    return Ok(Some((if k == key::LENGTH { 0 } else { LIST }, v)));
                }
            }
            Kind::Host(h) => {
                let h = h.clone();
                drop(b);
                if let Some(v) = h.get(self, &Value::Obj(o.clone()), k)? {
                    return Ok(Some((OPEN, v)));
                }
                return Ok(o.borrow().props.get(k).map(|p| (p.0, p.1.clone())));
            }
            Kind::Proxy(t, h) => {
                let (t, h) = (t.clone(), h.clone());
                drop(b);
                return match self.trap(&h, key::GET_OWN)? {
                    Some(f) => {
                        let d = self.call(&f, &h.into(), &[t.into(), k.value()])?;
                        if d.is_undef() { Ok(None) } else { self.from_descriptor(&d, None).map(Some) }
                    }
                    None => self.own(&t, k),
                };
            }
            _ => {}
        }
        Ok(b.props.get(k).map(|p| (p.0, p.1.clone())))
    }

    /// Gives a property of the object itself a value, whatever was there.
    pub fn define(&mut self, o: &ObjRc, k: Key, flags: u8, v: Value) -> R<bool> {
        self.fill(o);
        let proxy = if let Kind::Proxy(t, h) = &o.borrow().kind { Some((t.clone(), h.clone())) } else { None };
        if let Some((t, h)) = proxy {
            return match self.trap(&h, key::DEFINE_PROPERTY)? {
                Some(f) => {
                    let d = self.descriptor(flags, &v);
                    Ok(self.call(&f, &h.into(), &[t.into(), k.value(), d])?.truthy())
                }
                None => self.define(&t, k, flags, v),
            };
        }
        let mut b = o.borrow_mut();
        let b = &mut *b;
        match &mut b.kind {
            Kind::Array(a) => {
                if let Some(i) = k.as_index() {
                    if b.frozen || i >= a.len() && b.closed {
                        return Ok(false);
                    }
                    if i < a.len() {
                        a[i] = v;
                    } else if i == a.len() {
                        a.push(v);
                    } else if i < a.len() + MOST {
                        a.resize(i, Value::Hole);
                        a.push(v);
                    }
                    return Ok(true);
                }
                if k == key::LENGTH {
                    let n = v.to_num();
                    if b.frozen || n < 0.0 || n != n.trunc() || n as usize > a.len() + MOST {
                        return Ok(false);
                    }
                    a.resize(n as usize, Value::Hole);
                    b.frozen |= flags & WRITE == 0 && a.is_empty();
                    return Ok(true);
                }
            }
            Kind::Typed(d, at, n, e) => {
                if let Some(i) = k.as_index() {
                    let from = *at + i * e.size();
                    if i < *n && from + e.size() <= d.borrow().len() {
                        e.write(&mut d.borrow_mut()[from..], &v);
                    }
                    return Ok(true);
                }
            }
            _ => {}
        }
        match b.props.at(k) {
            Some(i) => {
                let (f, old) = b.props.slot(i);
                if *f & CHANGE == 0 && !is_private(k) {
                    // What may not be changed takes the same again.
                    let ok = *f == flags & !CHANGE | *f & CHANGE && same(old, &v) || *f & WRITE != 0 && flags & CHANGE == 0 && !matches!(v, Value::Pair(_));
                    if ok {
                        (*f, *old) = (flags, v);
                    }
                    return Ok(ok);
                }
                (*f, *old) = (flags, v);
            }
            None if b.closed => return Ok(false),
            None => b.props.push(k, flags, v),
        }
        Ok(true)
    }

    /// `o[k] = v`: whether the object took it.
    pub fn put(&mut self, o: &Value, k: Key, v: Value) -> R<bool> {
        let r = match o {
            Value::Obj(r) => r,
            Value::Undef | Value::Null | Value::Hole => return Err(self.type_error(&format!("Cannot set properties of {} (setting '{}')", o.text(), k.text()))),
            _ => {
                if let Some(p) = self.proto_of(o) {
                    if let Found::Getter(_) = look(&p, k) {
                        if let Some(f) = self.setter(&p, k)? {
                            self.call(&f, o, &[v])?;
                        }
                    }
                }
                return Ok(true);
            }
        };
        self.put_from(r, r, k, v)
    }

    /// What writes a property, when something in the chain does.
    pub fn setter(&mut self, o: &ObjRc, k: Key) -> R<Option<Value>> {
        let mut at = Some(o.clone());
        while let Some(o) = at {
            if let Some((_, v)) = o.borrow().props.get(k) {
                return Ok(if let Value::Pair(p) = v { Some(p.1.clone()).filter(|f| !f.is_undef()) } else { None });
            }
            at = o.borrow().proto.clone();
        }
        Ok(None)
    }

    /// Looks for who takes the value from `o` on; `to` gets it otherwise.
    pub fn put_from(&mut self, o: &ObjRc, to: &ObjRc, k: Key, v: Value) -> R<bool> {
        let own = Rc::ptr_eq(o, to);
        if own {
            let mut b = o.borrow_mut();
            let b = &mut *b;
            match &mut b.kind {
                Kind::Array(a) if !b.frozen => match k.as_index() {
                    Some(i) if i < a.len() && !matches!(a[i], Value::Hole | Value::Pair(_)) => {
                        a[i] = v;
                        return Ok(true);
                    }
                    Some(i) if i == a.len() && !b.closed => {
                        a.push(v);
                        return Ok(true);
                    }
                    _ => {}
                },
                Kind::Plain | Kind::Func(_) | Kind::Native(_) | Kind::Error | Kind::RegExp(_) | Kind::Own(_) => {
                    if let Some(i) = b.props.at(k) {
                        let (f, old) = b.props.slot(i);
                        if *f & WRITE != 0 && !matches!(old, Value::Pair(_)) {
                            *old = v;
                            return Ok(true);
                        }
                    }
                }
                _ => {}
            }
        }
        self.fill(o);
        let mut at = o.clone();
        loop {
            enum What {
                Proxy(ObjRc, ObjRc),
                Host(Rc<dyn Host>),
                Call(Value),
                No,
                Here,
                On(Option<ObjRc>),
            }
            let w = {
                let b = at.borrow();
                match (&b.kind, b.props.get(k)) {
                    (Kind::Proxy(t, h), _) => What::Proxy(t.clone(), h.clone()),
                    (Kind::Host(h), None) => What::Host(h.clone()),
                    (Kind::Array(a), _) if k.as_index().is_some_and(|i| matches!(a.get(i), Some(Value::Pair(_)))) => match k.as_index().map(|i| &a[i]) {
                        Some(Value::Pair(p)) if !p.1.is_undef() => What::Call(p.1.clone()),
                        _ => What::No,
                    },
                    (Kind::Array(a), _) if k == key::LENGTH || k.as_index().is_some_and(|i| i < a.len()) => if b.frozen { What::No } else { What::Here },
                    (Kind::Typed(..), _) if k.as_index().is_some() => What::Here,
                    (_, Some((_, Value::Pair(p)))) => if p.1.is_undef() { What::No } else { What::Call(p.1.clone()) },
                    (_, Some((f, _))) => if f & WRITE == 0 { What::No } else { What::Here },
                    _ => What::On(b.proto.clone()),
                }
            };
            match w {
                What::Proxy(t, h) => {
                    return match self.trap(&h, key::SET)? {
                        Some(f) => Ok(self.call(&f, &h.into(), &[t.into(), k.value(), v, to.clone().into()])?.truthy()),
                        None => {
                            let same = Rc::ptr_eq(&at, to);
                            self.put_from(&t, if same { &t } else { to }, k, v)
                        }
                    };
                }
                What::Host(h) => {
                    if h.set(self, &Value::Obj(to.clone()), k, &v)? {
                        return Ok(true);
                    }
                    let next = at.borrow().proto.clone();
                    match next {
                        Some(p) => at = p,
                        None => break,
                    }
                }
                What::Call(f) => {
                    self.call(&f, &to.clone().into(), &[v])?;
                    return Ok(true);
                }
                What::No => return Ok(false),
                What::Here | What::On(None) => break,
                What::On(Some(p)) => at = p,
            }
        }
        if k == key::LENGTH && matches!(to.borrow().kind, Kind::Array(_)) {
            let n = self.to_number(&v)?;
            if n < 0.0 || n != n.trunc() || n > 4294967295.0 {
                return Err(self.error("RangeError", "Invalid array length"));
            }
            return self.define(to, k, OPEN, n.into());
        }
        let v = if matches!(to.borrow().kind, Kind::Typed(..)) && k.as_index().is_some() && matches!(v, Value::Obj(_)) { Value::Num(self.to_number(&v)?) } else { v };
        let flags = to.borrow().props.get(k).map_or(OPEN, |p| p.0);
        self.define(to, k, flags, v)
    }

    /// `o[k] = v`, for the program itself.
    pub fn set(&mut self, o: &Value, k: Key, v: Value) -> R<()> {
        if self.put(o, k, v)? { Ok(()) } else { Err(self.type_error(&format!("Cannot assign to read only property '{}' of object", k.text()))) }
    }

    pub fn delete(&mut self, o: &ObjRc, k: Key) -> R<bool> {
        self.fill(o);
        enum What {
            Proxy(ObjRc, ObjRc),
            Host(Rc<dyn Host>),
        }
        let w = {
            let mut b = o.borrow_mut();
            let b = &mut *b;
            match &mut b.kind {
                Kind::Proxy(t, h) => What::Proxy(t.clone(), h.clone()),
                Kind::Host(h) if b.props.get(k).is_none() => What::Host(h.clone()),
                kind => {
                    if let (Kind::Array(a), Some(i)) = (kind, k.as_index()) {
                        if i < a.len() {
                            if b.frozen {
                                return Ok(false);
                            }
                            a[i] = Value::Hole;
                        }
                        return Ok(true);
                    }
                    if b.props.get(k).is_some_and(|p| p.0 & CHANGE == 0) {
                        return Ok(false);
                    }
                    b.props.remove(k);
                    return Ok(true);
                }
            }
        };
        match w {
            What::Proxy(t, h) => match self.trap(&h, key::DELETE_PROPERTY)? {
                Some(f) => Ok(self.call(&f, &h.into(), &[t.into(), k.value()])?.truthy()),
                None => self.delete(&t, k),
            },
            What::Host(h) => {
                h.delete(self, k);
                Ok(true)
            }
        }
    }

    /// The names of all properties of the object itself: numbers first,
    /// then words, then symbols.
    pub fn own_keys(&mut self, o: &ObjRc) -> R<Vec<Key>> {
        self.fill(o);
        let mut out = Vec::new();
        let mut host = None;
        let mut proxy = None;
        match &o.borrow().kind {
            Kind::Array(a) => out.extend(a.iter().enumerate().filter(|v| !matches!(v.1, Value::Hole)).map(|(i, _)| Key::index(i as u32))),
            Kind::Typed(_, _, n, _) => out.extend((0..*n).map(|i| Key::index(i as u32))),
            Kind::Boxed(Value::Str(s)) => out.extend((0..s.len16()).map(|i| Key::index(i as u32))),
            Kind::Host(h) => host = Some(h.clone()),
            Kind::Proxy(t, h) => proxy = Some((t.clone(), h.clone())),
            _ => {}
        }
        if let Some((t, h)) = proxy {
            return match self.trap(&h, key::OWN_KEYS)? {
                Some(f) => {
                    let l = self.call(&f, &h.into(), &[t.into()])?;
                    let l = self.items(&l)?;
                    l.iter().map(|k| self.key(k)).collect()
                }
                None => self.own_keys(&t),
            };
        }
        if let Some(h) = host {
            out = h.keys(self);
        }
        let b = o.borrow();
        let mut nums: Vec<Key> = b.props.iter().map(|p| p.0).filter(|k| k.as_index().is_some()).collect();
        nums.sort_by_key(|k| k.as_index());
        out.extend(nums);
        if matches!(b.kind, Kind::Array(_) | Kind::Boxed(Value::Str(_))) {
            out.push(key::LENGTH);
        }
        let mut symbols = Vec::new();
        for (k, ..) in b.props.iter().filter(|p| p.0.as_index().is_none()) {
            if !k.is_symbol() {
                out.push(k);
            } else if !is_private(k) {
                symbols.push(k);
            }
        }
        out.extend(symbols);
        Ok(out)
    }

    /// The names that `Object.keys` lists.
    pub fn listed(&mut self, o: &ObjRc) -> R<Vec<Key>> {
        let quick = matches!(o.borrow().kind, Kind::Plain | Kind::Func(_) | Kind::Native(_) | Kind::Error);
        let mut out = Vec::new();
        for k in self.own_keys(o)? {
            if k.is_symbol() {
                continue;
            }
            let yes = if quick { o.borrow().props.get(k).is_some_and(|p| p.0 & LIST != 0) } else { self.own(o, k)?.is_some_and(|p| p.0 & LIST != 0) };
            if yes {
                out.push(k);
            }
        }
        Ok(out)
    }

    /// What `for in` goes through.
    pub fn all_listed(&mut self, o: &ObjRc) -> R<Vec<Value>> {
        let mut out: Vec<Value> = Vec::new();
        let mut seen: std::collections::HashSet<Key> = Default::default();
        let mut at = Some(o.clone());
        let mut first = true;
        while let Some(o) = at {
            let next = self.proto(&o)?;
            if first && next.as_ref().is_none_or(|p| self.has_none(p)) {
                return Ok(self.listed(&o)?.into_iter().map(Key::value).collect());
            }
            first = false;
            for k in self.own_keys(&o)? {
                if !k.is_symbol() && seen.insert(k) && self.own(&o, k)?.is_some_and(|p| p.0 & LIST != 0) {
                    out.push(k.value());
                }
            }
            at = next;
        }
        Ok(out)
    }

    /// Whether nothing along the chain is listed.
    fn has_none(&self, o: &ObjRc) -> bool {
        let b = o.borrow();
        matches!(b.kind, Kind::Plain | Kind::Func(_) | Kind::Native(_)) && b.props.iter().all(|p| p.1 & LIST == 0) && b.proto.as_ref().is_none_or(|p| self.has_none(p))
            || matches!(&b.kind, Kind::Array(a) if a.is_empty()) && b.props.iter().all(|p| p.1 & LIST == 0) && b.proto.as_ref().is_none_or(|p| self.has_none(p))
    }

    pub fn proto(&mut self, o: &ObjRc) -> R<Option<ObjRc>> {
        let proxy = if let Kind::Proxy(t, h) = &o.borrow().kind { Some((t.clone(), h.clone())) } else { None };
        match proxy {
            Some((t, h)) => match self.trap(&h, key::GET_PROTO)? {
                Some(f) => Ok(self.call(&f, &h.into(), &[t.into()])?.as_obj().cloned()),
                None => self.proto(&t),
            },
            None => Ok(o.borrow().proto.clone()),
        }
    }

    pub fn set_proto(&mut self, o: &ObjRc, p: Option<ObjRc>) -> bool {
        let mut at = p.clone();
        while let Some(x) = at {
            if Rc::ptr_eq(&x, o) {
                return false;
            }
            at = x.borrow().proto.clone();
        }
        let mut b = o.borrow_mut();
        if b.closed && !match (&b.proto, &p) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        } {
            return false;
        }
        b.proto = p;
        true
    }

    /// What `{get, set, value, writable, enumerable, configurable}` says;
    /// `old` for what it leaves out.
    pub fn from_descriptor(&mut self, d: &Value, old: Option<(u8, Value)>) -> R<(u8, Value)> {
        let Some(o) = d.as_obj().cloned() else {
            return Err(self.type_error(&format!("Property description must be an object: {}", d.text())));
        };
        let (mut flags, was) = old.map_or((0, Value::Undef), |x| x);
        for (k, bit) in [(key::ENUMERABLE, LIST), (key::CONFIGURABLE, CHANGE), (key::WRITABLE, WRITE)] {
            if let Some(v) = self.find(&o, k, d)? {
                flags = if v.truthy() { flags | bit } else { flags & !bit };
            }
        }
        let (g, s) = (self.find(&o, key::GET, d)?, self.find(&o, key::SET, d)?);
        if g.is_some() || s.is_some() {
            for f in [&g, &s].into_iter().flatten() {
                if !f.is_undef() && !f.is_callable() {
                    return Err(self.type_error(&format!("Getter must be a function: {}", f.text())));
                }
            }
            let (a, b) = if let Value::Pair(p) = &was { (p.0.clone(), p.1.clone()) } else { (Value::Undef, Value::Undef) };
            return Ok((flags & !WRITE, Value::Pair(Rc::new((g.unwrap_or(a), s.unwrap_or(b))))));
        }
        match self.find(&o, key::VALUE, d)? {
            Some(v) => Ok((flags, v)),
            None => Ok((flags, was)),
        }
    }

    pub fn descriptor(&mut self, flags: u8, v: &Value) -> Value {
        let o = self.object();
        {
            let mut b = o.borrow_mut();
            match v {
                Value::Pair(p) => {
                    b.props.push(key::GET, OPEN, p.0.clone());
                    b.props.push(key::SET, OPEN, p.1.clone());
                }
                v => {
                    b.props.push(key::VALUE, OPEN, v.clone());
                    b.props.push(key::WRITABLE, OPEN, (flags & WRITE != 0).into());
                }
            }
            b.props.push(key::ENUMERABLE, OPEN, (flags & LIST != 0).into());
            b.props.push(key::CONFIGURABLE, OPEN, (flags & CHANGE != 0).into());
        }
        o.into()
    }

    // -- Making things

    pub fn object(&self) -> ObjRc {
        make(Kind::Plain, "Object", Some(self.p.object.clone()))
    }

    pub fn array(&self, l: Vec<Value>) -> Value {
        make(Kind::Array(l), "Array", Some(self.p.array.clone())).into()
    }

    /// An object with these properties.
    pub fn record(&self, l: impl IntoIterator<Item = (Key, Value)>) -> Value {
        let o = self.object();
        l.into_iter().for_each(|(k, v)| o.borrow_mut().props.put(k, OPEN, v));
        o.into()
    }

    pub fn native(&self, name: &str, length: usize, f: impl Fn(&mut Interp, &Value, &[Value]) -> R + 'static) -> ObjRc {
        let o = make(Kind::Native(Rc::new(f)), "Function", Some(self.p.function.clone()));
        {
            let mut b = o.borrow_mut();
            b.props.push(key::LENGTH, CHANGE, length.into());
            b.props.push(key::NAME, CHANGE, name.into());
        }
        o
    }

    /// Adds a function to an object of the language.
    pub fn method(&self, o: &ObjRc, name: &str, length: usize, f: impl Fn(&mut Interp, &Value, &[Value]) -> R + 'static) {
        let f = self.native(name, length, f);
        o.borrow_mut().props.put(Key::from(name), QUIET, f.into());
    }

    pub fn getter(&self, o: &ObjRc, k: Key, f: impl Fn(&mut Interp, &Value) -> R + 'static) {
        let f = self.native(&format!("get {}", name_text(Some(k)).text()), 0, move |it, this, _| f(it, this));
        o.borrow_mut().props.put(k, CHANGE, Value::Pair(Rc::new((f.into(), Value::Undef))));
    }

    /// An object for a value that is none.
    pub fn to_object(&mut self, v: &Value) -> R<ObjRc> {
        let class = match v {
            Value::Obj(o) => return Ok(o.clone()),
            Value::Str(_) => "String",
            Value::Num(_) => "Number",
            Value::Bool(_) => "Boolean",
            Value::Sym(_) => "Symbol",
            Value::BigInt(_) => "BigInt",
            _ => return Err(self.type_error("Cannot convert undefined or null to object")),
        };
        Ok(make(Kind::Boxed(v.clone()), class, self.proto_of(v)))
    }

    // -- Turning one into another

    /// A value that is no object. The hint is `"default"`, `"number"` or
    /// `"string"`.
    pub fn primitive(&mut self, v: &Value, hint: &str) -> R {
        let Value::Obj(o) = v else { return Ok(v.clone()) };
        let f = self.get(v, TO_PRIMITIVE)?;
        if !f.is_nullish() {
            let r = self.call(&f, v, &[hint.into()])?;
            return if let Value::Obj(_) = r { Err(self.type_error("Cannot convert object to primitive value")) } else { Ok(r) };
        }
        let date = matches!(o.borrow().kind, Kind::Date(_));
        let text = hint == "string" || hint == "default" && date;
        for k in if text { [key::TO_STRING, key::VALUE_OF] } else { [key::VALUE_OF, key::TO_STRING] } {
            let f = self.get(v, k)?;
            if f.is_callable() {
                let r = self.call(&f, v, &[])?;
                if !matches!(r, Value::Obj(_)) {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }

    pub fn to_text(&mut self, v: &Value) -> R<Str> {
        match v {
            Value::Str(s) => Ok(s.clone()),
            Value::Sym(_) => Err(self.type_error("Cannot convert a Symbol value to a string")),
            Value::Obj(_) => {
                let p = self.primitive(v, "string")?;
                self.to_text(&p)
            }
            v => Ok(v.text()),
        }
    }

    pub fn to_number(&mut self, v: &Value) -> R<f64> {
        match v {
            Value::Num(n) => Ok(*n),
            Value::Sym(_) => Err(self.type_error("Cannot convert a Symbol value to a number")),
            Value::BigInt(_) => Err(self.type_error("Cannot convert a BigInt value to a number")),
            Value::Obj(_) => {
                let p = self.primitive(v, "number")?;
                self.to_number(&p)
            }
            v => Ok(v.to_num()),
        }
    }

    /// A number, or a big one.
    pub fn numeric(&mut self, v: &Value) -> R {
        match v {
            Value::Num(_) | Value::BigInt(_) => Ok(v.clone()),
            Value::Obj(_) => {
                let p = self.primitive(v, "number")?;
                self.numeric(&p)
            }
            v => self.to_number(v).map(Value::Num),
        }
    }

    pub fn to_int(&mut self, v: &Value) -> R<f64> {
        let n = self.to_number(v)?;
        Ok(if n.is_nan() { 0.0 } else { n.trunc() + 0.0 })
    }

    pub fn key(&mut self, v: &Value) -> R<Key> {
        match v {
            Value::Num(n) if *n >= 0.0 && *n < 2147483647.0 && *n == n.trunc() => Ok(Key::index(*n as u32)),
            Value::Str(s) => Ok(Key::of(s)),
            Value::Sym(k) => Ok(*k),
            Value::Obj(_) => {
                let p = self.primitive(v, "string")?;
                self.key(&p)
            }
            v => Ok(Key::of(&v.text())),
        }
    }

    /// The place `v` in something of length `n`, where a negative one
    /// counts from the end.
    pub fn place(&mut self, v: Option<&Value>, n: usize, other: usize) -> R<usize> {
        match v {
            None | Some(Value::Undef) => Ok(other),
            Some(v) => {
                let i = self.to_int(v)?;
                Ok(if i < 0.0 { (n as f64 + i).max(0.0) } else { i.min(n as f64) } as usize)
            }
        }
    }

    pub fn length_of(&mut self, o: &Value) -> R<usize> {
        if let Value::Obj(r) = o {
            if let Kind::Array(a) = &r.borrow().kind {
                return Ok(a.len());
            }
        }
        let l = self.get(o, key::LENGTH)?;
        Ok(self.to_int(&l)?.clamp(0.0, 9007199254740991.0) as usize)
    }

    /// The values of something like an array.
    pub fn items(&mut self, o: &Value) -> R<Vec<Value>> {
        if let Value::Obj(r) = o {
            if let Kind::Array(a) = &r.borrow().kind {
                if !a.iter().any(|v| matches!(v, Value::Hole | Value::Pair(_))) {
                    return Ok(a.clone());
                }
            }
        }
        if o.is_nullish() {
            return Ok(Vec::new());
        }
        let n = self.length_of(o)?;
        if n > MOST {
            return Err(self.error("RangeError", "Invalid array length"));
        }
        (0..n).map(|i| self.get(o, Key::index(i as u32))).collect()
    }

    // -- Operators

    pub fn loose_eq(&mut self, a: &Value, b: &Value) -> R<bool> {
        use Value::*;
        Ok(match (a, b) {
            (Undef | Null, Undef | Null) => true,
            (Undef | Null, _) | (_, Undef | Null) => false,
            (Num(_), Num(_)) | (Str(_), Str(_)) | (Bool(_), Bool(_)) | (Obj(_), Obj(_)) | (Sym(_), Sym(_)) | (BigInt(_), BigInt(_)) => strict_eq(a, b),
            (Obj(_), _) => {
                let p = self.primitive(a, "default")?;
                self.loose_eq(&p, b)?
            }
            (_, Obj(_)) => {
                let p = self.primitive(b, "default")?;
                self.loose_eq(a, &p)?
            }
            (Sym(_), _) | (_, Sym(_)) => false,
            (BigInt(x), y) | (y, BigInt(x)) => match y {
                Str(s) => crate::js::bigint::BigInt::parse(s).is_some_and(|y| y == **x),
                y => x.cmp_f64(y.to_num()) == Some(std::cmp::Ordering::Equal),
            },
            (a, b) => a.to_num() == b.to_num(),
        })
    }

    pub fn add(&mut self, a: &Value, b: &Value) -> R {
        if let (Value::Str(a), Value::Str(b)) = (a, b) {
            return self.joined(a, b);
        }
        let (a, b) = (self.primitive(a, "default")?, self.primitive(b, "default")?);
        if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
            let (a, b) = (self.to_text(&a)?, self.to_text(&b)?);
            return self.joined(&a, &b);
        }
        self.math(super::parse::Bin::Add, &a, &b)
    }

    fn joined(&mut self, a: &Str, b: &Str) -> R {
        if a.bytes() + b.bytes() > 1 << 29 {
            return Err(self.error("RangeError", "Invalid string length"));
        }
        Ok(a.join(b).into())
    }

    pub fn math(&mut self, op: super::parse::Bin, a: &Value, b: &Value) -> R {
        use super::parse::Bin::*;
        let (a, b) = (self.numeric(a)?, self.numeric(b)?);
        match (&a, &b) {
            (Value::Num(x), Value::Num(y)) => Ok(Value::Num(number(op, *x, *y))),
            (Value::BigInt(x), Value::BigInt(y)) => {
                let r: Option<BigInt> = match op {
                    Add => Some(x.add(y)),
                    Sub => Some(x.sub(y)),
                    Mul => Some(x.mul(y)),
                    Div | Mod => match x.divrem(y) {
                        Some((q, r)) => Some(if op == Div { q } else { r }),
                        None => return Err(self.error("RangeError", "Division by zero")),
                    },
                    Exp => x.pow(y),
                    And => Some(x.and(y)),
                    Or => Some(x.or(y)),
                    Xor => Some(x.xor(y)),
                    Shl => x.shl(y),
                    Shr => Some(x.shr(y)),
                    _ => return Err(self.type_error("BigInts have no unsigned right shift, use >> instead")),
                };
                match r {
                    Some(r) => Ok(Value::BigInt(Rc::new(r))),
                    None => Err(self.error("RangeError", "Maximum BigInt size exceeded")),
                }
            }
            _ => Err(self.type_error("Cannot mix BigInt and other types, use explicit conversions")),
        }
    }

    /// `<`, `>`, `<=` and `>=`.
    pub fn less(&mut self, op: super::parse::Bin, a: &Value, b: &Value) -> R<bool> {
        use super::parse::Bin::*;
        use std::cmp::Ordering;
        let (a, b) = (self.primitive(a, "number")?, self.primitive(b, "number")?);
        let o = match (&a, &b) {
            (Value::Str(x), Value::Str(y)) => Some(order(x, y)),
            (Value::BigInt(x), Value::BigInt(y)) => Some(x.cmp(y)),
            (Value::BigInt(x), y) => x.cmp_f64(if matches!(y, Value::Sym(_)) { self.to_number(y)? } else { y.to_num() }),
            (x, Value::BigInt(y)) => y.cmp_f64(x.to_num()).map(Ordering::reverse),
            (x, y) => self.to_number(x)?.partial_cmp(&self.to_number(y)?),
        };
        Ok(match (op, o) {
            (_, None) => false,
            (Lt, Some(o)) => o == Ordering::Less,
            (Gt, Some(o)) => o == Ordering::Greater,
            (Le, Some(o)) => o != Ordering::Greater,
            (_, Some(o)) => o != Ordering::Less,
        })
    }

    pub fn instance_of(&mut self, v: &Value, c: &Value) -> R<bool> {
        let Value::Obj(f) = c else { return Err(self.type_error("Right-hand side of 'instanceof' is not callable")) };
        let own = self.get(c, HAS_INSTANCE)?;
        if !own.is_nullish() && !matches!((&own, &self.p.has_instance), (Value::Obj(a), Some(b)) if Rc::ptr_eq(a, b)) {
            return Ok(self.call(&own, c, std::slice::from_ref(v))?.truthy());
        }
        if !f.borrow().is_callable() {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.is_made_by(v, c)
    }

    pub fn is_made_by(&mut self, v: &Value, c: &Value) -> R<bool> {
        // A bound function stands for the one it was made of.
        let bound = c.as_obj().and_then(|o| o.borrow().props.get(self.p.bound).map(|p| p.1.clone()));
        if let Some(b) = bound {
            return self.instance_of(v, &b);
        }
        let Value::Obj(o) = v else { return Ok(false) };
        let Value::Obj(p) = self.get(c, key::PROTOTYPE)? else { return Ok(false) };
        let mut at = self.proto(o)?;
        while let Some(x) = at {
            if Rc::ptr_eq(&x, &p) {
                return Ok(true);
            }
            at = self.proto(&x)?;
        }
        Ok(false)
    }

    // -- Going through things

    /// What goes through `v`, and its function: [`Value::Hole`] when it is
    /// gone through here, `Null` for a generator.
    pub fn iter(&mut self, v: &Value) -> R<(Value, Value)> {
        let f = if v.is_nullish() { Value::Undef } else { self.get(v, ITERATOR)? };
        if !f.is_callable() {
            return Err(self.type_error(&format!("{} is not iterable", if let Value::Obj(_) = v { "object".into() } else { v.text() })));
        }
        if let (Value::Obj(f), Value::Obj(o)) = (&f, v) {
            if Rc::ptr_eq(f, &self.p.array_values) && matches!(o.borrow().kind, Kind::Array(_)) {
                return Ok((make(Kind::Walk(Walk::Array(v.clone(), 0, Part::Values)), "Array Iterator", None).into(), Value::Hole));
            }
        }
        let it = self.call(&f, v, &[])?;
        if !matches!(it, Value::Obj(_)) {
            return Err(self.type_error(&format!("Result of the Symbol.iterator method is not an object: {}", it.text())));
        }
        self.iter_of(it)
    }

    pub fn iter_of(&mut self, it: Value) -> R<(Value, Value)> {
        let next = self.get(&it, key::NEXT)?;
        let known = |a: &ObjRc| matches!(&next, Value::Obj(n) if Rc::ptr_eq(n, a));
        let next = if known(&self.p.walk_next) {
            Value::Hole
        } else if known(&self.p.generator_next) {
            Value::Null
        } else {
            next
        };
        Ok((it, next))
    }

    pub fn iter_next(&mut self, it: &Value, next: &Value) -> R<Option<Value>> {
        match (it, next) {
            (_, Value::Undef) => Ok(None),
            (Value::Obj(o), Value::Hole) => self.walk(o),
            (Value::Obj(o), Value::Null) => {
                let (v, done) = self.resume(o, super::vm::Input::Send(Value::Undef))?;
                Ok((!done).then_some(v))
            }
            _ => {
                let r = self.call(next, it, &[])?;
                if !matches!(r, Value::Obj(_)) {
                    return Err(self.type_error(&format!("Iterator result {} is not an object", r.text())));
                }
                if self.get(&r, key::DONE)?.truthy() { Ok(None) } else { self.get(&r, key::VALUE).map(Some) }
            }
        }
    }

    pub fn iter_close(&mut self, it: &Value, next: &Value) -> R<()> {
        if matches!(next, Value::Undef | Value::Hole) {
            return Ok(());
        }
        let f = self.get(it, key::RETURN)?;
        if !f.is_nullish() {
            self.call(&f, it, &[])?;
        }
        Ok(())
    }

    /// The next one of what is gone through here.
    pub fn walk(&mut self, o: &ObjRc) -> R<Option<Value>> {
        let (v, i, part) = {
            let mut b = o.borrow_mut();
            let Kind::Walk(w) = &mut b.kind else { return Err(self.type_error("this is no iterator")) };
            match w {
                Walk::List(l) => return Ok(l.next()),
                Walk::Text(s, i) => {
                    let n = s.len16();
                    if *i >= n {
                        return Ok(None);
                    }
                    let u = s.unit(*i).unwrap_or(0);
                    let two = (0xD800..0xDC00).contains(&u) && s.unit(*i + 1).is_some_and(|l| (0xDC00..0xE000).contains(&l));
                    *i += 1 + two as usize;
                    return Ok(Some(s.cut(*i - 1 - two as usize, *i).into()));
                }
                Walk::Map(m, i, part) => {
                    let m = m.borrow();
                    let (Kind::Map(d) | Kind::Set(d)) = &m.kind else { return Ok(None) };
                    while matches!(d.list.get(*i), Some((Value::Hole, _))) {
                        *i += 1;
                    }
                    let Some((k, v)) = d.list.get(*i) else {
                        *i = usize::MAX;
                        return Ok(None);
                    };
                    *i += 1;
                    let v = if let Kind::Set(_) = m.kind { k } else { v };
                    return Ok(Some(match part {
                        Part::Keys => k.clone(),
                        Part::Values => v.clone(),
                        Part::Both => self.array(vec![k.clone(), v.clone()]),
                    }));
                }
                Walk::Array(v, i, part) => {
                    if let (Value::Obj(a), Part::Values) = (&*v, &part) {
                        if let Kind::Array(a) = &a.borrow().kind {
                            match a.get(*i) {
                                None => {
                                    *i = usize::MAX;
                                    return Ok(None);
                                }
                                Some(Value::Hole | Value::Pair(_)) => {}
                                Some(v) => {
                                    *i += 1;
                                    return Ok(Some(v.clone()));
                                }
                            }
                        }
                    }
                    if *i == usize::MAX {
                        return Ok(None);
                    }
                    *i += 1;
                    (v.clone(), *i - 1, *part)
                }
            }
        };
        if i >= self.length_of(&v)? {
            if let Kind::Walk(Walk::Array(_, i, _)) = &mut o.borrow_mut().kind {
                *i = usize::MAX;
            }
            return Ok(None);
        }
        if part == Part::Keys {
            return Ok(Some(i.into()));
        }
        let x = self.get(&v, Key::index(i as u32))?;
        Ok(Some(if part == Part::Both { self.array(vec![i.into(), x]) } else { x }))
    }

    /// Goes through `v` until the function says no.
    pub fn each(&mut self, v: &Value, mut f: impl FnMut(&mut Interp, Value) -> R<bool>) -> R<()> {
        let (it, next) = self.iter(v)?;
        while let Some(x) = self.iter_next(&it, &next)? {
            match f(self, x) {
                Ok(true) => {}
                Ok(false) => return self.iter_close(&it, &next),
                Err(e) => {
                    let _ = self.iter_close(&it, &next);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn list(&mut self, v: &Value) -> R<Vec<Value>> {
        let mut out = Vec::new();
        self.each(v, |it, x| {
            out.push(x);
            if out.len() > MOST { Err(it.error("RangeError", "Invalid array length")) } else { Ok(true) }
        })?;
        Ok(out)
    }

    pub fn iter_result(&self, v: Value, done: bool) -> Value {
        let o = self.object();
        {
            let mut b = o.borrow_mut();
            b.props.push(key::VALUE, OPEN, v);
            b.props.push(key::DONE, OPEN, done.into());
        }
        o.into()
    }

    pub fn walker(&self, w: Walk) -> Value {
        let (class, p) = match &w {
            Walk::Array(..) | Walk::List(_) => ("Array Iterator", &self.p.array_walk),
            Walk::Text(..) => ("String Iterator", &self.p.string_walk),
            Walk::Map(o, ..) => if matches!(o.borrow().kind, Kind::Set(_)) { ("Set Iterator", &self.p.set_walk) } else { ("Map Iterator", &self.p.map_walk) },
        };
        make(Kind::Walk(w), class, Some(p.clone())).into()
    }

    // -- Errors

    pub fn error(&mut self, name: &str, message: &str) -> Value {
        let p = self.p.errors.iter().find(|e| e.0 == name).map_or(self.p.error.clone(), |e| e.1.clone());
        let o = make(Kind::Error, "Error", Some(p));
        {
            let mut b = o.borrow_mut();
            b.props.push(key::STACK, QUIET, format!("{name}: {message}").into());
            b.props.push(key::MESSAGE, QUIET, message.into());
        }
        o.into()
    }

    pub fn type_error(&mut self, message: &str) -> Value {
        self.error("TypeError", message)
    }
}

/// How many elements an array may grow by at once.
pub const MOST: usize = 50_000_000;

/// How a function with this name is called.
pub fn name_text(k: Option<Key>) -> Value {
    match k {
        None => "".into(),
        Some(k) if is_private(k) => k.text().into(),
        Some(k) if k.is_symbol() => format!("[{}]", k.text()).into(),
        Some(k) => k.text().into(),
    }
}

/// What an operator makes of two numbers.
#[inline]
pub fn number(op: super::parse::Bin, x: f64, y: f64) -> f64 {
    use super::parse::Bin::*;
    match op {
        Add => x + y,
        Sub => x - y,
        Mul => x * y,
        Div => x / y,
        Mod => {
            let (a, b) = (x as i64, y as i64);
            if a as f64 == x && b as f64 == y && a > 0 && b > 0 { (a % b) as f64 } else { x % y }
        }
        Exp => power(x, y),
        And => (int32(x) & int32(y)) as f64,
        Or => (int32(x) | int32(y)) as f64,
        Xor => (int32(x) ^ int32(y)) as f64,
        Shl => int32(x).wrapping_shl(int32(y) as u32 & 31) as f64,
        Shr => int32(x).wrapping_shr(int32(y) as u32 & 31) as f64,
        Ushr => (int32(x) as u32).wrapping_shr(int32(y) as u32 & 31) as f64,
        _ => f64::NAN,
    }
}

pub fn power(x: f64, y: f64) -> f64 {
    if y.is_nan() || x.abs() == 1.0 && y.is_infinite() { f64::NAN } else { x.powf(y) }
}
