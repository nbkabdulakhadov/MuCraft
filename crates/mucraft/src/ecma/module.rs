//! Modules: they are loaded, linked and run in their order.

use super::compile::{Code, Source};
use super::object::R;
use super::value::*;
use super::vm::{Interp, Var};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Module {
    pub name: String,
    code: Rc<Code>,
    vars: RefCell<Vec<Var>>,
    /// What it asks for, and who that is.
    asks: RefCell<Vec<(Str, Rc<Module>)>>,
    linked: Cell<bool>,
    /// The promise of its end, once it runs.
    ran: RefCell<Option<ObjRc>>,
    space: RefCell<Option<ObjRc>>,
}

/// A module as an object: its exports are read where they are.
struct Space(Vec<(Key, Var)>);

impl Host for Space {
    fn get(&self, it: &mut Interp, _: &Value, k: Key) -> R<Option<Value>> {
        let Some((_, v)) = self.0.iter().find(|e| e.0 == k) else { return Ok(None) };
        let v = v.borrow().clone();
        if let Value::Hole = v {
            return Err(it.error("ReferenceError", &format!("Cannot access '{}' before initialization", k.text())));
        }
        Ok(Some(v))
    }

    fn set(&self, it: &mut Interp, _: &Value, k: Key, _: &Value) -> R<bool> {
        Err(it.type_error(&format!("Cannot assign to read only property '{}' of object '[object Module]'", k.text())))
    }

    fn keys(&self, _: &mut Interp) -> Vec<Key> {
        self.0.iter().map(|e| e.0).collect()
    }
}

impl Interp {
    /// Runs the text of a module, and what it asks for before it.
    pub fn run_module_text(&mut self, text: &str, name: &str) -> R<ObjRc> {
        let m = self.make_module(text, name)?;
        self.modules.insert(name.to_string(), m.clone());
        self.load_asked(&m)?;
        self.link(&m)?;
        Ok(self.start(&m))
    }

    fn make_module(&mut self, text: &str, name: &str) -> R<Rc<Module>> {
        let source = Rc::new(Source { name: name.into(), text: text.into() });
        match super::parse::script(text, true).and_then(|f| super::compile::module(&f, source)) {
            Ok(code) => {
                let vars = (0..code.names.len()).map(|i| Rc::new(RefCell::new(if i < code.plain { Value::Undef } else { Value::Hole }))).collect();
                Ok(Rc::new(Module { name: name.into(), code, vars: RefCell::new(vars), asks: Default::default(), linked: Cell::new(false), ran: Default::default(), space: Default::default() }))
            }
            Err(w) => Err(self.syntax_error(&w, name)),
        }
    }

    fn load(&mut self, name: &str, from: &str) -> R<Rc<Module>> {
        let Some(l) = self.loader.clone() else {
            return Err(self.type_error(&format!("Failed to resolve module specifier '{name}'")));
        };
        let (full, text) = match l(self, name, from) {
            Ok(x) => x,
            Err(e) => return Err(self.type_error(&e)),
        };
        if let Some(m) = self.modules.get(&full) {
            return Ok(m.clone());
        }
        let m = self.make_module(&text, &full)?;
        self.modules.insert(full, m.clone());
        self.load_asked(&m)?;
        Ok(m)
    }

    fn load_asked(&mut self, m: &Rc<Module>) -> R<()> {
        let Some(l) = &m.code.module else { return Ok(()) };
        for a in &l.asks {
            if !m.asks.borrow().iter().any(|x| x.0 == *a) {
                let to = self.load(a, &m.name)?;
                m.asks.borrow_mut().push((a.clone(), to));
            }
        }
        Ok(())
    }

    fn asked(&self, m: &Module, name: &Str) -> Option<Rc<Module>> {
        m.asks.borrow().iter().find(|x| x.0 == *name).map(|x| x.1.clone())
    }

    /// The variable that a module gives under a name.
    fn exported(&mut self, m: &Rc<Module>, k: Key, seen: &mut Vec<(String, Key)>) -> Option<Var> {
        if seen.iter().any(|s| s.0 == m.name && s.1 == k) {
            return None;
        }
        seen.push((m.name.clone(), k));
        let l = m.code.module.as_ref()?;
        if let Some((here, _)) = l.exports.iter().find(|e| e.1 == k) {
            // What was taken from another is its variable.
            if let Some((from, there, _)) = l.imports.iter().find(|i| i.2 == *here) {
                let o = self.asked(m, from)?;
                return match there {
                    Some(t) => self.exported(&o, *t, seen),
                    None => Some(Rc::new(RefCell::new(self.space(&o).into()))),
                };
            }
            let i = m.code.names.iter().position(|n| n == here)?;
            return Some(m.vars.borrow()[i].clone());
        }
        for (from, there, out) in &l.from {
            let o = self.asked(m, from)?;
            match (there, out) {
                (Some(t), Some(x)) if *x == k => return self.exported(&o, *t, seen),
                (None, Some(x)) if *x == k => return Some(Rc::new(RefCell::new(self.space(&o).into()))),
                (None, None) if k != key::DEFAULT => {
                    if let Some(v) = self.exported(&o, k, seen) {
                        return Some(v);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn names(&self, m: &Rc<Module>, seen: &mut Vec<String>, out: &mut Vec<Key>) {
        if seen.contains(&m.name) {
            return;
        }
        seen.push(m.name.clone());
        let Some(l) = &m.code.module else { return };
        out.extend(l.exports.iter().map(|e| e.1));
        for (from, _, x) in &l.from {
            match x {
                Some(x) => out.push(*x),
                None => {
                    if let Some(o) = self.asked(m, from) {
                        let mut l = Vec::new();
                        self.names(&o, seen, &mut l);
                        out.extend(l.into_iter().filter(|k| *k != key::DEFAULT));
                    }
                }
            }
        }
    }

    /// The module as an object.
    pub fn space(&mut self, m: &Rc<Module>) -> ObjRc {
        if let Some(o) = &*m.space.borrow() {
            return o.clone();
        }
        let o = make(Kind::Plain, "Module", None);
        *m.space.borrow_mut() = Some(o.clone());
        let mut names = Vec::new();
        self.names(m, &mut Vec::new(), &mut names);
        names.sort_by(|a, b| order(&a.text(), &b.text()));
        names.dedup();
        let l = names.into_iter().filter_map(|k| Some((k, self.exported(m, k, &mut Vec::new())?))).collect();
        let mut b = o.borrow_mut();
        b.kind = Kind::Host(Rc::new(Space(l)));
        b.props.push(TO_STRING_TAG, 0, "Module".into());
        b.closed = true;
        drop(b);
        o
    }

    fn link(&mut self, m: &Rc<Module>) -> R<()> {
        if m.linked.replace(true) {
            return Ok(());
        }
        let asks: Vec<Rc<Module>> = m.asks.borrow().iter().map(|x| x.1.clone()).collect();
        for a in &asks {
            self.link(a)?;
        }
        let Some(l) = &m.code.module else { return Ok(()) };
        for (from, there, here) in &l.imports {
            let Some(o) = self.asked(m, from) else { continue };
            let v = match there {
                Some(t) => match self.exported(&o, *t, &mut Vec::new()) {
                    Some(v) => v,
                    None => return Err(self.error("SyntaxError", &format!("The requested module '{from}' does not provide an export named '{}'", t.text()))),
                },
                None => Rc::new(RefCell::new(self.space(&o).into())),
            };
            if let Some(i) = m.code.names.iter().position(|n| n == here) {
                m.vars.borrow_mut()[i] = v;
            }
        }
        Ok(())
    }

    /// Runs a module after those that it asks for: the promise of its end.
    fn start(&mut self, m: &Rc<Module>) -> ObjRc {
        if let Some(p) = &*m.ran.borrow() {
            return p.clone();
        }
        let done = self.promise();
        *m.ran.borrow_mut() = Some(done.clone());
        let asks: Vec<Rc<Module>> = m.asks.borrow().iter().map(|x| x.1.clone()).collect();
        let mut wait = Vec::new();
        for a in &asks {
            let around = a.ran.borrow().is_some();
            let p = self.start(a);
            let state = if let Kind::Promise(p) = &p.borrow().kind {
                match &p.state {
                    State::Waiting => None,
                    State::Done(_) => Some(Ok(())),
                    State::Failed(e) => Some(Err(e.clone())),
                }
            } else {
                Some(Ok(()))
            };
            match state {
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    self.then(&p, super::value::Then::Call(Value::Undef, Value::Undef, None));
                    self.reject(&done, e);
                    return done;
                }
                // One that is in a circle with this one is not waited for.
                None if around => {}
                None => wait.push(p),
            }
        }
        self.after(wait, m.clone(), done.clone());
        done
    }

    /// Runs the module when all are there.
    fn after(&mut self, mut wait: Vec<ObjRc>, m: Rc<Module>, done: ObjRc) {
        let Some(p) = wait.pop() else {
            let vars = m.vars.borrow().clone();
            let p = self.run_module(m.code.clone(), vars);
            // An end that is there already is known at once.
            let ended = matches!(&p.borrow().kind, Kind::Promise(p) if matches!(p.state, State::Done(_)));
            if ended {
                return self.resolve(&done, Value::Undef);
            }
            let (a, b) = self.settlers(&done);
            return self.then(&p, Then::Call(a, b, None));
        };
        let d = done.clone();
        let rest = RefCell::new(Some((wait, m)));
        let go = self.native("", 0, move |it, _, _| {
            if let Some((w, m)) = rest.borrow_mut().take() {
                it.after(w, m, d.clone());
            }
            Ok(Value::Undef)
        });
        let no = self.native("", 1, move |it, _, a| {
            it.reject(&done, a[0].clone());
            Ok(Value::Undef)
        });
        self.then(&p, Then::Call(go.into(), no.into(), None));
    }

    /// `import(…)`.
    pub fn import(&mut self, name: &str, from: &str) -> Value {
        let p = self.promise();
        let r = self.load(name, from).and_then(|m| {
            self.link(&m)?;
            Ok(m)
        });
        match r {
            Err(e) => self.reject(&p, e),
            Ok(m) => {
                let end = self.start(&m);
                let q = p.clone();
                let yes = self.native("", 0, move |it, _, _| {
                    let o = it.space(&m);
                    it.resolve(&q, o.into());
                    Ok(Value::Undef)
                });
                let q = p.clone();
                let no = self.native("", 1, move |it, _, a| {
                    it.reject(&q, a[0].clone());
                    Ok(Value::Undef)
                });
                self.then(&end, Then::Call(yes.into(), no.into(), None));
            }
        }
        p.into()
    }
}
