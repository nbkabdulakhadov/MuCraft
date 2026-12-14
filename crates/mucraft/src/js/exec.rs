//! Resumable execution of generator and async function bodies (after
//! `lower`, suspensions only occur at statement level), promises with a
//! job queue, timers, and the iteration protocol.

use super::ast::*;
use super::lower::stmt_suspends;
use super::*;
use std::cell::{Cell, RefCell};

/// What a suspended body waits for.
pub enum Signal {
    Yield(Value),
    Await(Value),
    Done(Value),
}

#[derive(Clone)]
pub enum Resume {
    Next(Value),
    Throw(Value),
    Return(Value),
}

#[derive(Clone)]
enum Completion {
    Return(Value),
    Break(Option<Rc<str>>),
    Continue(Option<Rc<str>>),
    Throw(Value),
}

#[derive(Clone)]
enum Body {
    List(Rc<Vec<Stmt>>),
    One(Rc<Stmt>),
}

impl Body {
    fn get(&self, i: usize) -> Option<&Stmt> {
        match self {
            Body::List(l) => l.get(i),
            Body::One(s) => (i == 0).then_some(&**s),
        }
    }
}

enum LoopKind {
    While { cond: Expr, body: Rc<Stmt> },
    DoWhile { cond: Expr, body: Rc<Stmt>, first: bool },
    For { test: Option<Expr>, update: Option<Expr>, body: Rc<Stmt>, started: bool, per_iter: Vec<Rc<str>> },
    ForOf { iter: IterState, head: ForHead, body: Rc<Stmt> },
    ForIn { keys: Vec<String>, pos: usize, head: ForHead, body: Rc<Stmt> },
}

enum TryPhase {
    Body,
    Catch,
    Finally(Option<Completion>),
}

enum Frame {
    Stmts { body: Body, idx: usize, scope: Rc<Scope> },
    Loop { kind: LoopKind, label: Option<Rc<str>>, scope: Rc<Scope> },
    Try { catch: Option<(Option<Pattern>, Rc<Vec<Stmt>>)>, finally: Option<Rc<Vec<Stmt>>>, phase: TryPhase, scope: Rc<Scope> },
    Switch,
    Label(Rc<str>),
}

enum Pending {
    None,
    Declare(Rc<str>, Rc<Scope>),
    Discard,
}

pub struct Coroutine {
    frames: Vec<Frame>,
    f: Rc<Fctx>,
    pending: Pending,
    delegate: Option<IterState>,
}

pub struct Generator {
    pub co: Option<Coroutine>,
    pub is_async: bool,
    pub running: bool,
    pub started: bool,
    /// Async generators: queued (request, promise).
    queue: VecDeque<(Resume, Value)>,
}

enum Step {
    Go,
    Complete(Completion),
    Suspend(Signal),
}

/// Iteration state for for-of, spread and destructuring.
pub enum IterState {
    Array(ObjRc, usize),
    Str(Vec<char>, usize),
    List(Vec<Value>, usize),
    Object { iter: Value, next: Value, done: bool },
}

impl Interp {
    // -----------------------------------------------------------------
    // Iteration

    pub fn iterate(&mut self, v: &Value) -> Result<IterState, Value> {
        let key = format!("{SYM}iterator");
        match v {
            Value::Str(s) => {
                let m = self.get_r(v, &key)?;
                if self.is_builtin(&m, "string_iter") {
                    return Ok(IterState::Str(s.chars().collect(), 0));
                }
                self.iterator_from_method(v, m)
            }
            Value::Obj(o) => {
                let m = self.get_r(v, &key)?;
                let fast = {
                    let b = o.borrow();
                    match &b.kind {
                        Kind::Array(_) if self.is_builtin(&m, "array_values") => Some(IterState::Array(o.clone(), 0)),
                        Kind::Set(d) if self.is_builtin(&m, "set_values") => Some(IterState::List(d.live().into_iter().map(|e| e.0).collect(), 0)),
                        Kind::Map(d) if self.is_builtin(&m, "map_entries") => Some(IterState::List(d.live().into_iter().map(|(k, v)| new_array(vec![k, v])).collect(), 0)),
                        _ => None,
                    }
                };
                if let Some(s) = fast {
                    return Ok(s);
                }
                self.iterator_from_method(v, m)
            }
            _ => Err(self.type_error(&format!("{} is not iterable", v.to_str()))),
        }
    }

    fn iterator_from_method(&mut self, v: &Value, m: Value) -> Result<IterState, Value> {
        if !m.is_callable() {
            return Err(self.type_error(&format!("{} is not iterable", if v.type_of() == "object" { "object".to_string() } else { v.to_str() })));
        }
        let iter = self.call(&m, v.clone(), vec![])?;
        if !matches!(iter, Value::Obj(_)) {
            return Err(self.type_error("result of the Symbol.iterator method is not an object"));
        }
        let next = self.get_r(&iter, "next")?;
        Ok(IterState::Object { iter, next, done: false })
    }

    fn is_builtin(&self, f: &Value, name: &str) -> bool {
        match (f, self.global.lookup(&format!("\u{0}builtin:{name}"))) {
            (Value::Obj(a), Some(Value::Obj(b))) => Rc::ptr_eq(a, &b),
            _ => false,
        }
    }

    pub fn iter_next(&mut self, st: &mut IterState) -> Result<Option<Value>, Value> {
        match st {
            IterState::Array(o, i) => {
                let v = match &o.borrow().kind {
                    Kind::Array(a) => a.get(*i).cloned(),
                    _ => None,
                };
                *i += 1;
                Ok(v)
            }
            IterState::Str(c, i) => {
                let v = c.get(*i).map(|ch| Value::str(&ch.to_string()));
                *i += 1;
                Ok(v)
            }
            IterState::List(v, i) => {
                let x = v.get(*i).cloned();
                *i += 1;
                Ok(x)
            }
            IterState::Object { iter, next, done } => {
                if *done {
                    return Ok(None);
                }
                let r = self.call(next, iter.clone(), vec![])?;
                if !matches!(r, Value::Obj(_)) {
                    return Err(self.type_error("iterator result is not an object"));
                }
                if self.get_r(&r, "done")?.truthy() {
                    *done = true;
                    return Ok(None);
                }
                Ok(Some(self.get_r(&r, "value")?))
            }
        }
    }

    /// Calls `return()` on an iterator left early.
    pub fn iter_close(&mut self, st: &IterState) {
        if let IterState::Object { iter, done: false, .. } = st {
            let r = self.get(iter, "return");
            if r.is_callable() {
                let _ = self.call(&r, iter.clone(), vec![]);
            }
        }
    }

    pub fn collect(&mut self, v: &Value) -> Result<Vec<Value>, Value> {
        if let Value::Obj(o) = v {
            if let Kind::Array(a) = &o.borrow().kind {
                if o.borrow().proto.is_none() {
                    return Ok(a.clone());
                }
            }
        }
        let mut it = self.iterate(v)?;
        let mut out = Vec::new();
        while let Some(x) = self.iter_next(&mut it)? {
            out.push(x);
            if out.len() > 1 << 24 {
                return Err(self.make_error("RangeError", "iterable too long"));
            }
        }
        Ok(out)
    }

    pub fn iter_result(&mut self, value: Value, done: bool) -> Value {
        let o = new_obj("Object", Kind::Plain);
        if let Value::Obj(ob) = &o {
            let mut b = ob.borrow_mut();
            b.props.push((Rc::from("value"), value));
            b.props.push((Rc::from("done"), Value::Bool(done)));
        }
        o
    }

    // -----------------------------------------------------------------
    // Coroutines

    pub(crate) fn start_coroutine(&mut self, c: &Rc<Closure>, scope: Rc<Scope>, f: Rc<Fctx>) -> Result<Value, Value> {
        let co = Coroutine { frames: vec![Frame::Stmts { body: Body::List(c.def.body.clone()), idx: 0, scope }], f, pending: Pending::None, delegate: None };
        let kind = c.def.kind;
        if kind.is_generator() {
            let g = Generator { co: Some(co), is_async: kind.is_async(), running: false, started: false, queue: VecDeque::new() };
            let gv = new_obj("Generator", Kind::Generator(Rc::new(RefCell::new(g))));
            // The prototype comes from the generator function's `prototype`.
            return Ok(gv);
        }
        // Async function: run to the first await, return a promise.
        let promise = self.new_promise();
        let cell = Rc::new(RefCell::new(Some(co)));
        self.drive_async(cell, promise.clone(), Resume::Next(Value::Undef));
        Ok(promise)
    }

    fn drive_async(&mut self, cell: Rc<RefCell<Option<Coroutine>>>, promise: Value, input: Resume) {
        let Some(mut co) = cell.borrow_mut().take() else { return };
        let r = self.run_co(&mut co, input);
        *cell.borrow_mut() = Some(co);
        match r {
            Ok(Signal::Await(v)) => {
                let p = self.promise_resolve_value(v);
                let (c1, c2) = (cell.clone(), cell.clone());
                let (p1, p2) = (promise.clone(), promise);
                let ok = native(move |it, _, a| {
                    it.drive_async(c1.clone(), p1.clone(), Resume::Next(a.first().cloned().unwrap_or(Value::Undef)));
                    Ok(Value::Undef)
                });
                let err = native(move |it, _, a| {
                    it.drive_async(c2.clone(), p2.clone(), Resume::Throw(a.first().cloned().unwrap_or(Value::Undef)));
                    Ok(Value::Undef)
                });
                self.promise_then(&p, ok, err);
            }
            Ok(Signal::Done(v)) | Ok(Signal::Yield(v)) => self.resolve_promise(&promise, v),
            Err(e) => self.reject_promise(&promise, e),
        }
    }

    /// generator.next / return / throw.
    pub(crate) fn generator_resume(&mut self, g: &Rc<RefCell<Generator>>, input: Resume) -> Result<Value, Value> {
        if g.borrow().is_async {
            let promise = self.new_promise();
            g.borrow_mut().queue.push_back((input, promise.clone()));
            if !g.borrow().running {
                self.async_gen_pump(g.clone());
            }
            return Ok(promise);
        }
        if g.borrow().running {
            return Err(self.type_error("generator is already running"));
        }
        let (co, started) = {
            let mut b = g.borrow_mut();
            (b.co.take(), b.started)
        };
        let Some(mut co) = co else {
            return match input {
                Resume::Throw(e) => Err(e),
                Resume::Return(v) => Ok(self.iter_result(v, true)),
                Resume::Next(_) => Ok(self.iter_result(Value::Undef, true)),
            };
        };
        if !started {
            match &input {
                Resume::Return(v) => return Ok(self.iter_result(v.clone(), true)),
                Resume::Throw(e) => return Err(e.clone()),
                _ => {}
            }
        }
        g.borrow_mut().running = true;
        g.borrow_mut().started = true;
        let r = self.run_co(&mut co, input);
        let mut b = g.borrow_mut();
        b.running = false;
        match r {
            Ok(Signal::Yield(v)) => {
                b.co = Some(co);
                drop(b);
                Ok(self.iter_result(v, false))
            }
            Ok(Signal::Done(v)) => {
                drop(b);
                Ok(self.iter_result(v, true))
            }
            Ok(Signal::Await(_)) => {
                drop(b);
                Err(self.make_error("SyntaxError", "await in a non-async generator"))
            }
            Err(e) => Err(e),
        }
    }

    /// Runs queued requests of an async generator.
    fn async_gen_pump(&mut self, g: Rc<RefCell<Generator>>) {
        loop {
            let Some((input, promise)) = g.borrow().queue.front().cloned() else { return };
            let co = g.borrow_mut().co.take();
            let Some(mut co) = co else {
                g.borrow_mut().queue.pop_front();
                match input {
                    Resume::Throw(e) => self.reject_promise(&promise, e),
                    Resume::Next(_) => {
                        let r = self.iter_result(Value::Undef, true);
                        self.resolve_promise(&promise, r)
                    }
                    Resume::Return(v) => {
                        let r = self.iter_result(v, true);
                        self.resolve_promise(&promise, r)
                    }
                }
                continue;
            };
            g.borrow_mut().running = true;
            g.borrow_mut().started = true;
            let r = self.run_co(&mut co, input);
            g.borrow_mut().running = false;
            match r {
                Ok(Signal::Await(v)) => {
                    g.borrow_mut().co = Some(co);
                    g.borrow_mut().running = true;
                    // Resume the same request when the awaited value settles.
                    let p = self.promise_resolve_value(v);
                    let (g1, g2) = (g.clone(), g.clone());
                    let ok = native(move |it, _, a| {
                        if let Some(front) = g1.borrow_mut().queue.front_mut() {
                            front.0 = Resume::Next(a.first().cloned().unwrap_or(Value::Undef));
                        }
                        g1.borrow_mut().running = false;
                        it.async_gen_pump(g1.clone());
                        Ok(Value::Undef)
                    });
                    let err = native(move |it, _, a| {
                        if let Some(front) = g2.borrow_mut().queue.front_mut() {
                            front.0 = Resume::Throw(a.first().cloned().unwrap_or(Value::Undef));
                        }
                        g2.borrow_mut().running = false;
                        it.async_gen_pump(g2.clone());
                        Ok(Value::Undef)
                    });
                    self.promise_then(&p, ok, err);
                    return;
                }
                Ok(Signal::Yield(v)) => {
                    g.borrow_mut().co = Some(co);
                    g.borrow_mut().queue.pop_front();
                    let r = self.iter_result(v, false);
                    self.resolve_promise(&promise, r);
                }
                Ok(Signal::Done(v)) => {
                    g.borrow_mut().queue.pop_front();
                    let r = self.iter_result(v, true);
                    self.resolve_promise(&promise, r);
                }
                Err(e) => {
                    g.borrow_mut().queue.pop_front();
                    self.reject_promise(&promise, e);
                }
            }
        }
    }

    fn apply_pending(&mut self, co: &mut Coroutine, v: Value) {
        match std::mem::replace(&mut co.pending, Pending::None) {
            Pending::Declare(n, s) => s.declare(&n, v),
            Pending::Discard | Pending::None => {}
        }
    }

    /// Runs a coroutine until it suspends or finishes.
    fn run_co(&mut self, co: &mut Coroutine, input: Resume) -> Result<Signal, Value> {
        // Resumption: a delegated yield* first.
        let mut completion: Option<Completion> = None;
        if let Some(mut it) = co.delegate.take() {
            let res = match &input {
                Resume::Next(v) => match &it {
                    IterState::Object { iter, next, .. } => {
                        let (iter, next) = (iter.clone(), next.clone());
                        self.call(&next, iter, vec![v.clone()]).map(Some)
                    }
                    _ => self.iter_next(&mut it).map(|x| x.map(|v| self.iter_result(v, false))),
                },
                Resume::Throw(e) => match &it {
                    IterState::Object { iter, .. } => {
                        let t = self.get(iter, "throw");
                        if t.is_callable() {
                            self.call(&t, iter.clone(), vec![e.clone()]).map(Some)
                        } else {
                            self.iter_close(&it);
                            Err(self.type_error("the delegated iterator has no 'throw' method"))
                        }
                    }
                    _ => Err(e.clone()),
                },
                Resume::Return(v) => match &it {
                    IterState::Object { iter, .. } => {
                        let r = self.get(iter, "return");
                        if r.is_callable() {
                            match self.call(&r, iter.clone(), vec![v.clone()]) {
                                Ok(res) => {
                                    if self.get(&res, "done").truthy() {
                                        completion = Some(Completion::Return(self.get(&res, "value")));
                                        Ok(None)
                                    } else {
                                        Ok(Some(res))
                                    }
                                }
                                Err(e) => Err(e),
                            }
                        } else {
                            completion = Some(Completion::Return(v.clone()));
                            Ok(None)
                        }
                    }
                    _ => {
                        completion = Some(Completion::Return(v.clone()));
                        Ok(None)
                    }
                },
            };
            match res {
                Err(e) => completion = Some(Completion::Throw(e)),
                Ok(None) if completion.is_none() => {
                    // Built-in iterator exhausted.
                    self.apply_pending(co, Value::Undef);
                }
                Ok(None) => {}
                Ok(Some(r)) => {
                    if self.get_r(&r, "done").unwrap_or(Value::Bool(true)).truthy() {
                        let v = self.get(&r, "value");
                        self.apply_pending(co, v);
                    } else {
                        let v = self.get(&r, "value");
                        co.delegate = Some(it);
                        return Ok(Signal::Yield(v));
                    }
                }
            }
        } else {
            match input {
                Resume::Next(v) => self.apply_pending(co, v),
                Resume::Throw(e) => {
                    co.pending = Pending::None;
                    completion = Some(Completion::Throw(e));
                }
                Resume::Return(v) => {
                    co.pending = Pending::None;
                    completion = Some(Completion::Return(v));
                }
            }
        }
        if let Some(c) = completion {
            if let Some(esc) = self.unwind(co, c) {
                return self.escape(esc);
            }
        }
        loop {
            self.tick()?;
            let Some(top) = co.frames.last_mut() else { return Ok(Signal::Done(Value::Undef)) };
            let step = match top {
                Frame::Stmts { body, idx, scope } => {
                    let (body, i, scope) = (body.clone(), *idx, scope.clone());
                    match body.get(i) {
                        None => {
                            co.frames.pop();
                            self.child_done(co)
                        }
                        Some(s) => {
                            if let Some(Frame::Stmts { idx, .. }) = co.frames.last_mut() {
                                *idx += 1;
                            }
                            self.exec(co, s, &scope)
                        }
                    }
                }
                _ => self.child_done(co),
            };
            match step {
                Step::Go => {}
                Step::Suspend(s) => return Ok(s),
                Step::Complete(c) => {
                    if let Some(esc) = self.unwind(co, c) {
                        return self.escape(esc);
                    }
                }
            }
        }
    }

    fn escape(&mut self, c: Completion) -> Result<Signal, Value> {
        match c {
            Completion::Return(v) => Ok(Signal::Done(v)),
            Completion::Throw(e) => Err(e),
            Completion::Break(_) | Completion::Continue(_) => Err(self.make_error("SyntaxError", "illegal break or continue")),
        }
    }

    /// The top frame's child finished normally.
    fn child_done(&mut self, co: &mut Coroutine) -> Step {
        let f = co.f.clone();
        let Some(top) = co.frames.last_mut() else { return Step::Go };
        match top {
            Frame::Stmts { .. } => Step::Go,
            Frame::Switch | Frame::Label(_) => {
                co.frames.pop();
                Step::Go
            }
            Frame::Try { finally, phase, .. } => match phase {
                TryPhase::Body | TryPhase::Catch => match finally.clone() {
                    Some(fb) => {
                        *phase = TryPhase::Finally(None);
                        let scope = match co.frames.last() {
                            Some(Frame::Try { scope, .. }) => scope.clone(),
                            _ => unreachable!(),
                        };
                        let sc = self.block_scope(&fb, &scope);
                        co.frames.push(Frame::Stmts { body: Body::List(fb), idx: 0, scope: sc });
                        Step::Go
                    }
                    None => {
                        co.frames.pop();
                        Step::Go
                    }
                },
                TryPhase::Finally(pending) => {
                    let p = pending.take();
                    co.frames.pop();
                    match p {
                        Some(c) => Step::Complete(c),
                        None => Step::Go,
                    }
                }
            },
            Frame::Loop { kind, scope: loop_scope, .. } => {
                let scope = loop_scope.clone();
                match self.loop_step(kind, &scope, &f) {
                    Ok(Some((body, sc))) => {
                        if matches!(kind, LoopKind::For { per_iter, .. } if !per_iter.is_empty()) {
                            // The next iteration copies this one's bindings.
                            *loop_scope = sc.clone();
                        }
                        co.frames.push(Frame::Stmts { body: Body::One(body), idx: 0, scope: sc });
                        Step::Go
                    }
                    Ok(None) => {
                        co.frames.pop();
                        Step::Go
                    }
                    Err(e) => Step::Complete(Completion::Throw(e)),
                }
            }
        }
    }

    /// Advances a loop: Some(body, scope) to run the body again, None when done.
    fn loop_step(&mut self, kind: &mut LoopKind, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<Option<(Rc<Stmt>, Rc<Scope>)>, Value> {
        match kind {
            LoopKind::While { cond, body } => Ok(if self.expr(cond, scope, f)?.truthy() { Some((body.clone(), scope.clone())) } else { None }),
            LoopKind::DoWhile { cond, body, first } => {
                if *first {
                    *first = false;
                    return Ok(Some((body.clone(), scope.clone())));
                }
                Ok(if self.expr(cond, scope, f)?.truthy() { Some((body.clone(), scope.clone())) } else { None })
            }
            LoopKind::For { test, update, body, started, per_iter } => {
                let sc = if !per_iter.is_empty() && *started {
                    // Fresh bindings per iteration.
                    let next = Scope::new(scope.parent.clone());
                    for n in per_iter.iter() {
                        next.declare(n, scope.lookup(n).unwrap_or(Value::Undef));
                    }
                    next
                } else {
                    scope.clone()
                };
                if *started {
                    if let Some(u) = update {
                        self.expr(u, &sc, f)?;
                    }
                }
                *started = true;
                if let Some(t) = test {
                    if !self.expr(t, &sc, f)?.truthy() {
                        return Ok(None);
                    }
                }
                Ok(Some((body.clone(), sc)))
            }
            LoopKind::ForOf { iter, head, body } => match self.iter_next(iter)? {
                Some(v) => {
                    let sc = self.for_head(head, v, scope, f)?;
                    Ok(Some((body.clone(), sc)))
                }
                None => Ok(None),
            },
            LoopKind::ForIn { keys, pos, head, body } => {
                if *pos >= keys.len() {
                    return Ok(None);
                }
                let k = keys[*pos].clone();
                *pos += 1;
                let sc = self.for_head(head, Value::str(&k), scope, f)?;
                Ok(Some((body.clone(), sc)))
            }
        }
    }

    /// Propagates an abrupt completion through the frames; returns it if
    /// it leaves the function.
    fn unwind(&mut self, co: &mut Coroutine, c: Completion) -> Option<Completion> {
        let mut c = c;
        while let Some(top) = co.frames.last_mut() {
            match top {
                Frame::Stmts { .. } => {
                    co.frames.pop();
                }
                Frame::Loop { label, kind, .. } => {
                    let matches = |l: &Option<Rc<str>>| l.is_none() || l.as_ref() == label.as_ref();
                    match &c {
                        Completion::Continue(l) if matches(l) => return None,
                        Completion::Break(l) if matches(l) => {
                            if let LoopKind::ForOf { iter, .. } = kind {
                                let it = std::mem::replace(iter, IterState::List(vec![], 0));
                                self.iter_close(&it);
                            }
                            co.frames.pop();
                            return None;
                        }
                        _ => {
                            if let LoopKind::ForOf { iter, .. } = kind {
                                if !matches!(c, Completion::Throw(_)) {
                                    let it = std::mem::replace(iter, IterState::List(vec![], 0));
                                    self.iter_close(&it);
                                }
                            }
                            co.frames.pop();
                        }
                    }
                }
                Frame::Switch => {
                    co.frames.pop();
                    if matches!(c, Completion::Break(None)) {
                        return None;
                    }
                }
                Frame::Label(l) => {
                    let hit = matches!(&c, Completion::Break(Some(x)) if x == l);
                    co.frames.pop();
                    if hit {
                        return None;
                    }
                }
                Frame::Try { catch, finally, phase, scope } => match phase {
                    TryPhase::Body => {
                        if let (Completion::Throw(e), Some((param, cb))) = (&c, catch.clone()) {
                            *phase = TryPhase::Catch;
                            let cs = Scope::new(Some(scope.clone()));
                            let f = co.f.clone();
                            if let Some(p) = &param {
                                if let Err(e2) = self.bind(p, e.clone(), &cs, &f, Bind::Decl(VarKind::Let)) {
                                    c = Completion::Throw(e2);
                                    continue;
                                }
                            }
                            self.hoist(&cb, &cs, false);
                            co.frames.push(Frame::Stmts { body: Body::List(cb), idx: 0, scope: cs });
                            return None;
                        }
                        if let Some(fb) = finally.clone() {
                            *phase = TryPhase::Finally(Some(c));
                            let sc = self.block_scope(&fb, &scope.clone());
                            co.frames.push(Frame::Stmts { body: Body::List(fb), idx: 0, scope: sc });
                            return None;
                        }
                        co.frames.pop();
                    }
                    TryPhase::Catch => {
                        if let Some(fb) = finally.clone() {
                            *phase = TryPhase::Finally(Some(c));
                            let sc = self.block_scope(&fb, &scope.clone());
                            co.frames.push(Frame::Stmts { body: Body::List(fb), idx: 0, scope: sc });
                            return None;
                        }
                        co.frames.pop();
                    }
                    TryPhase::Finally(_) => {
                        co.frames.pop();
                    }
                },
            }
        }
        Some(c)
    }

    fn flow_to_step(r: Result<Flow, Value>) -> Step {
        match r {
            Ok(Flow::Normal) => Step::Go,
            Ok(Flow::Return(v)) => Step::Complete(Completion::Return(v)),
            Ok(Flow::Break(l)) => Step::Complete(Completion::Break(l)),
            Ok(Flow::Continue(l)) => Step::Complete(Completion::Continue(l)),
            Err(e) => Step::Complete(Completion::Throw(e)),
        }
    }

    /// Executes one statement of a coroutine body.
    fn exec(&mut self, co: &mut Coroutine, s: &Stmt, scope: &Rc<Scope>) -> Step {
        let f = co.f.clone();
        if !stmt_suspends(s) {
            return Self::flow_to_step(self.stmt(s, scope, &f, None));
        }
        let suspend = |it: &mut Interp, co: &mut Coroutine, e: &Expr, pending: Pending| -> Step {
            match e {
                Expr::Yield(arg, delegate) => {
                    let v = match arg {
                        Some(a) => match it.expr(a, scope, &f) {
                            Ok(v) => v,
                            Err(e) => return Step::Complete(Completion::Throw(e)),
                        },
                        None => Value::Undef,
                    };
                    co.pending = pending;
                    if *delegate {
                        let mut iter = match it.iterate(&v) {
                            Ok(i) => i,
                            Err(e) => return Step::Complete(Completion::Throw(e)),
                        };
                        // First step of the delegation.
                        let r = match &iter {
                            IterState::Object { iter: io, next, .. } => {
                                let (io, next) = (io.clone(), next.clone());
                                it.call(&next, io, vec![Value::Undef])
                            }
                            _ => match it.iter_next(&mut iter) {
                                Ok(Some(x)) => Ok(it.iter_result(x, false)),
                                Ok(None) => Ok(it.iter_result(Value::Undef, true)),
                                Err(e) => Err(e),
                            },
                        };
                        match r {
                            Err(e) => Step::Complete(Completion::Throw(e)),
                            Ok(res) => {
                                if it.get(&res, "done").truthy() {
                                    let v = it.get(&res, "value");
                                    it.apply_pending(co, v);
                                    Step::Go
                                } else {
                                    let v = it.get(&res, "value");
                                    co.delegate = Some(iter);
                                    Step::Suspend(Signal::Yield(v))
                                }
                            }
                        }
                    } else {
                        Step::Suspend(Signal::Yield(v))
                    }
                }
                Expr::Await(a) => match it.expr(a, scope, &f) {
                    Ok(v) => {
                        co.pending = pending;
                        Step::Suspend(Signal::Await(v))
                    }
                    Err(e) => Step::Complete(Completion::Throw(e)),
                },
                _ => Step::Complete(Completion::Throw(Value::str("internal: not a suspension"))),
            }
        };
        match s {
            Stmt::Var(VarKind::Let, decls) if decls.len() == 1 && matches!(&decls[0], (Pattern::Ident(_), Some(Expr::Yield(..) | Expr::Await(_)))) => {
                let (Pattern::Ident(n), Some(e)) = &decls[0] else { unreachable!() };
                scope.declare(n, Value::Undef);
                suspend(self, co, e, Pending::Declare(n.clone(), scope.clone()))
            }
            Stmt::Expr(e @ (Expr::Yield(..) | Expr::Await(_))) => suspend(self, co, e, Pending::Discard),
            Stmt::Block(b) => {
                let sc = self.block_scope(b, scope);
                co.frames.push(Frame::Stmts { body: Body::List(b.clone()), idx: 0, scope: sc });
                Step::Go
            }
            Stmt::If(c, a, b) => match self.expr(c, scope, &f) {
                Ok(v) => {
                    let branch = if v.truthy() { Some(a.clone()) } else { b.clone() };
                    if let Some(br) = branch {
                        co.frames.push(Frame::Stmts { body: Body::One(br), idx: 0, scope: scope.clone() });
                    }
                    Step::Go
                }
                Err(e) => Step::Complete(Completion::Throw(e)),
            },
            Stmt::Labeled(l, inner) => {
                if matches!(&**inner, Stmt::While(..) | Stmt::DoWhile(..) | Stmt::For(..) | Stmt::ForOf(..) | Stmt::ForIn(..)) {
                    self.push_loop(co, inner, scope, Some(l.clone()))
                } else {
                    co.frames.push(Frame::Label(l.clone()));
                    co.frames.push(Frame::Stmts { body: Body::One(inner.clone()), idx: 0, scope: scope.clone() });
                    Step::Go
                }
            }
            Stmt::While(..) | Stmt::DoWhile(..) | Stmt::For(..) | Stmt::ForOf(..) | Stmt::ForIn(..) => {
                let rc = Rc::new(s.clone());
                self.push_loop(co, &rc, scope, None)
            }
            Stmt::Try(b, c, fin) => {
                co.frames.push(Frame::Try { catch: c.clone(), finally: fin.clone(), phase: TryPhase::Body, scope: scope.clone() });
                let sc = self.block_scope(b, scope);
                co.frames.push(Frame::Stmts { body: Body::List(b.clone()), idx: 0, scope: sc });
                Step::Go
            }
            Stmt::Switch(d, cases) => {
                let v = match self.expr(d, scope, &f) {
                    Ok(v) => v,
                    Err(e) => return Step::Complete(Completion::Throw(e)),
                };
                let mut start = None;
                for (i, (t, _)) in cases.iter().enumerate() {
                    if let Some(t) = t {
                        match self.expr(t, scope, &f) {
                            Ok(x) if strict_eq(&v, &x) => {
                                start = Some(i);
                                break;
                            }
                            Ok(_) => {}
                            Err(e) => return Step::Complete(Completion::Throw(e)),
                        }
                    }
                }
                let start = start.or_else(|| cases.iter().position(|(t, _)| t.is_none()));
                if let Some(st) = start {
                    let body: Vec<Stmt> = cases[st..].iter().flat_map(|(_, b)| b.iter().cloned()).collect();
                    co.frames.push(Frame::Switch);
                    let sc = Scope::new(Some(scope.clone()));
                    self.hoist(&body, &sc, false);
                    co.frames.push(Frame::Stmts { body: Body::List(Rc::new(body)), idx: 0, scope: sc });
                }
                Step::Go
            }
            other => Self::flow_to_step(self.stmt(other, scope, &f, None)),
        }
    }

    fn push_loop(&mut self, co: &mut Coroutine, s: &Rc<Stmt>, scope: &Rc<Scope>, label: Option<Rc<str>>) -> Step {
        let f = co.f.clone();
        let (kind, sc) = match &**s {
            Stmt::While(c, b) => (LoopKind::While { cond: c.clone(), body: b.clone() }, scope.clone()),
            Stmt::DoWhile(b, c) => (LoopKind::DoWhile { cond: c.clone(), body: b.clone(), first: true }, scope.clone()),
            Stmt::For(init, test, update, body) => {
                let per_iter: Vec<Rc<str>> = match init.as_deref() {
                    Some(Stmt::Var(VarKind::Let | VarKind::Const, ds)) => {
                        let mut n = Vec::new();
                        for (p, _) in ds {
                            p.names(&mut n);
                        }
                        n
                    }
                    _ => Vec::new(),
                };
                let sc = Scope::new(Some(scope.clone()));
                if let Some(i) = init {
                    if let Err(e) = self.stmt(i, &sc, &f, None) {
                        return Step::Complete(Completion::Throw(e));
                    }
                }
                (LoopKind::For { test: test.clone(), update: update.clone(), body: body.clone(), started: false, per_iter }, sc)
            }
            Stmt::ForOf(head, obj, body) => {
                let v = match self.expr(obj, scope, &f) {
                    Ok(v) => v,
                    Err(e) => return Step::Complete(Completion::Throw(e)),
                };
                match self.iterate(&v) {
                    Ok(iter) => (LoopKind::ForOf { iter, head: head.clone(), body: body.clone() }, scope.clone()),
                    Err(e) => return Step::Complete(Completion::Throw(e)),
                }
            }
            Stmt::ForIn(head, obj, body) => {
                let v = match self.expr(obj, scope, &f) {
                    Ok(v) => v,
                    Err(e) => return Step::Complete(Completion::Throw(e)),
                };
                let keys = self.for_in_keys(&v);
                (LoopKind::ForIn { keys, pos: 0, head: head.clone(), body: body.clone() }, scope.clone())
            }
            _ => return Step::Go,
        };
        co.frames.push(Frame::Loop { kind, label, scope: sc });
        Step::Go
    }

    // -----------------------------------------------------------------
    // Promises

    pub fn new_promise(&mut self) -> Value {
        let p = new_obj("Promise", Kind::Promise(PromiseData { state: PState::Pending, reactions: Vec::new() }));
        if let Value::Obj(o) = &p {
            o.borrow_mut().proto = Some(self.promise_proto.clone());
        }
        p
    }

    pub fn promise_state(&self, p: &Value) -> Option<PState> {
        match p {
            Value::Obj(o) => match &o.borrow().kind {
                Kind::Promise(d) => Some(d.state.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Resolve functions for a promise (each settles it at most once).
    pub fn resolvers(&mut self, p: &Value) -> (Value, Value) {
        let done = Rc::new(Cell::new(false));
        let (p1, p2, d1, d2) = (p.clone(), p.clone(), done.clone(), done);
        let res = native(move |it, _, a| {
            if !d1.replace(true) {
                it.resolve_promise(&p1, a.first().cloned().unwrap_or(Value::Undef));
            }
            Ok(Value::Undef)
        });
        let rej = native(move |it, _, a| {
            if !d2.replace(true) {
                it.reject_promise(&p2, a.first().cloned().unwrap_or(Value::Undef));
            }
            Ok(Value::Undef)
        });
        (res, rej)
    }

    pub fn resolve_promise(&mut self, p: &Value, v: Value) {
        if let (Value::Obj(a), Value::Obj(b)) = (p, &v) {
            if Rc::ptr_eq(a, b) {
                let e = self.type_error("chaining cycle detected for promise");
                return self.reject_promise(p, e);
            }
        }
        if let Value::Obj(_) = &v {
            let then = match self.get_r(&v, "then") {
                Ok(t) => t,
                Err(e) => return self.reject_promise(p, e),
            };
            if then.is_callable() {
                let (res, rej) = self.resolvers(p);
                let job = native(move |it, _, _| {
                    if let Err(e) = it.call(&then, v.clone(), vec![res.clone(), rej.clone()]) {
                        let _ = it.call(&rej, Value::Undef, vec![e]);
                    }
                    Ok(Value::Undef)
                });
                self.jobs.push_back((job, vec![]));
                return;
            }
        }
        self.settle(p, PState::Fulfilled(v));
    }

    pub fn reject_promise(&mut self, p: &Value, e: Value) {
        self.settle(p, PState::Rejected(e));
    }

    fn settle(&mut self, p: &Value, st: PState) {
        let Value::Obj(o) = p else { return };
        let reactions = {
            let mut b = o.borrow_mut();
            let Kind::Promise(d) = &mut b.kind else { return };
            if !matches!(d.state, PState::Pending) {
                return;
            }
            d.state = st.clone();
            std::mem::take(&mut d.reactions)
        };
        for r in reactions {
            self.schedule_reaction(r, &st);
        }
    }

    fn schedule_reaction(&mut self, (ok, err, derived): (Value, Value, Value), st: &PState) {
        let (handler, value, rejected) = match st {
            PState::Fulfilled(v) => (ok, v.clone(), false),
            PState::Rejected(e) => (err, e.clone(), true),
            PState::Pending => return,
        };
        let job = native(move |it, _, _| {
            if handler.is_callable() {
                match it.call(&handler, Value::Undef, vec![value.clone()]) {
                    Ok(r) => it.resolve_promise(&derived, r),
                    Err(e) => it.reject_promise(&derived, e),
                }
            } else if rejected {
                it.reject_promise(&derived, value.clone());
            } else {
                it.resolve_promise(&derived, value.clone());
            }
            Ok(Value::Undef)
        });
        self.jobs.push_back((job, vec![]));
    }

    /// promise.then(ok, err) returning the derived promise.
    pub fn promise_then(&mut self, p: &Value, ok: Value, err: Value) -> Value {
        let derived = self.new_promise();
        let Value::Obj(o) = p else { return derived };
        let st = match &o.borrow().kind {
            Kind::Promise(d) => d.state.clone(),
            _ => return derived,
        };
        match st {
            PState::Pending => {
                if let Kind::Promise(d) = &mut o.borrow_mut().kind {
                    d.reactions.push((ok, err, derived.clone()));
                }
            }
            st => self.schedule_reaction((ok, err, derived.clone()), &st),
        }
        derived
    }

    /// Promise.resolve(v).
    pub fn promise_resolve_value(&mut self, v: Value) -> Value {
        if let Value::Obj(o) = &v {
            if matches!(o.borrow().kind, Kind::Promise(_)) {
                return v;
            }
        }
        let p = self.new_promise();
        self.resolve_promise(&p, v);
        p
    }

    // -----------------------------------------------------------------
    // Jobs and timers

    pub fn add_timer(&mut self, f: Value, delay: f64, args: Vec<Value>, repeat: bool) -> u64 {
        self.timer_seq += 1;
        let id = self.timer_seq;
        let d = if delay.is_finite() { delay.max(0.0) } else { 0.0 };
        self.timers.push(Timer { at: self.clock + d, seq: id, id, f, args, interval: repeat.then_some(d.max(1.0)) });
        id
    }

    pub fn clear_timer(&mut self, id: u64) {
        self.timers.retain(|t| t.id != id);
    }

    /// Drains the job queue, then runs due timers in time order (virtual
    /// clock), until nothing is left or the step limit is reached.
    pub fn run_jobs(&mut self) -> Result<(), Value> {
        let mut fired = 0u32;
        loop {
            while let Some((f, args)) = self.jobs.pop_front() {
                self.tick()?;
                if let Err(e) = self.call(&f, Value::Undef, args) {
                    self.output.push(format!("uncaught (in promise): {}", e.to_str()));
                }
            }
            if self.timers.is_empty() || fired > 10_000 {
                return Ok(());
            }
            let i = (0..self.timers.len()).min_by(|&a, &b| self.timers[a].at.total_cmp(&self.timers[b].at).then(self.timers[a].seq.cmp(&self.timers[b].seq))).unwrap();
            let t = self.timers.remove(i);
            self.clock = self.clock.max(t.at);
            fired += 1;
            if let Some(iv) = t.interval {
                self.timer_seq += 1;
                self.timers.push(Timer { at: self.clock + iv, seq: self.timer_seq, id: t.id, f: t.f.clone(), args: t.args.clone(), interval: Some(iv) });
            }
            let r = if t.f.is_callable() {
                self.call(&t.f, Value::Undef, t.args)
            } else {
                // A string of code (Acrobat's app.setTimeOut).
                let src = t.f.to_str();
                self.eval_nested(&src)
            };
            if let Err(e) = r {
                self.output.push(format!("uncaught exception in timer: {}", e.to_str()));
            }
        }
    }

    /// Runs code in the global scope from inside a running script (eval).
    pub fn eval_nested(&mut self, src: &str) -> Result<Value, Value> {
        let prog = match parse::parse_program(src) {
            Ok(p) => p,
            Err(e) => return Err(self.make_error("SyntaxError", &e)),
        };
        let scope = self.global.clone();
        let f = Rc::new(Fctx { this: Value::Undef, home: None, new_target: Value::Undef, class: None });
        self.hoist(&prog, &scope, true);
        let mut last = Value::Undef;
        for s in &prog {
            if let Stmt::Expr(e) = s {
                last = self.expr(e, &scope, &f)?;
                continue;
            }
            if let Flow::Return(v) = self.stmt(s, &scope, &f, None)? {
                return Ok(v);
            }
        }
        Ok(last)
    }
}
