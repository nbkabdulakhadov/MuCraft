//! The machine: it runs the code of functions, one step after the other.

use super::compile::{Code, Op, Source};
use super::object::{number, R};
use super::parse::{Bin, Ctor};
use super::value::*;
use crate::js::regex::Regex;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

pub type Var = Rc<RefCell<Value>>;

/// A function, with what it takes from around it.
pub struct Closure {
    pub code: Rc<Code>,
    pub ups: Box<[Var]>,
    /// Where `super` begins.
    pub home: Option<ObjRc>,
    /// The fields of a class.
    pub fields: RefCell<Vec<(Value, Value)>>,
}

/// A call that is going on, or waits.
pub struct Frame {
    closure: Rc<Closure>,
    pc: usize,
    /// Its variables, and then what it works with.
    v: Vec<Value>,
    started: bool,
    /// What a generator is told to end with.
    leaving: Option<Value>,
    /// What an asynchronous function answers.
    promise: Option<ObjRc>,
}

enum Exit {
    Return(Value),
    Yield(Value),
    Await(Value),
}

/// What a generator is told.
pub enum Input {
    Send(Value),
    Throw(Value),
    Return(Value),
}

/// An asynchronous generator.
pub struct Stream {
    frame: RefCell<Option<Box<Frame>>>,
    queue: RefCell<VecDeque<(Input, ObjRc)>>,
    busy: Cell<bool>,
}

/// What is done when the script that runs has ended.
pub enum Job {
    Then(Value, Value, Option<ObjRc>, bool),
    Go(ObjRc, Input),
    /// Another kind of promise is asked for its value.
    Follow(Value, Value, ObjRc),
    Call(Value, Vec<Value>),
}

/// The objects that others have their properties from.
#[derive(Clone)]
pub struct Protos {
    pub object: ObjRc,
    pub function: ObjRc,
    pub array: ObjRc,
    pub string: ObjRc,
    pub number: ObjRc,
    pub boolean: ObjRc,
    pub symbol: ObjRc,
    pub bigint: ObjRc,
    pub error: ObjRc,
    pub errors: Vec<(&'static str, ObjRc)>,
    pub arguments: ObjRc,
    pub iterator: ObjRc,
    pub array_walk: ObjRc,
    pub string_walk: ObjRc,
    pub map_walk: ObjRc,
    pub set_walk: ObjRc,
    pub generator: ObjRc,
    pub async_generator: ObjRc,
    pub promise: ObjRc,
    pub regexp: ObjRc,
    pub date: ObjRc,
    pub map: ObjRc,
    pub set: ObjRc,
    // Functions that are known by themselves.
    pub array_values: ObjRc,
    pub walk_next: ObjRc,
    pub generator_next: ObjRc,
    pub has_instance: Option<ObjRc>,
    /// Under which a bound function has the one it stands for.
    pub bound: Key,
}

/// Where texts of modules come from: what is asked for and who asks; the
/// full name and the text.
pub type Loader = Rc<dyn Fn(&mut Interp, &str, &str) -> Result<(String, String), String>>;

pub struct Interp {
    /// Goes first: it empties what the others hold.
    _alive: Alive,
    pub global: ObjRc,
    pub p: Protos,
    /// `let`, `const` and `class` of scripts; those with 0 are constant.
    lets: Props,
    pub jobs: VecDeque<Job>,
    pool: Vec<Vec<Value>>,
    /// Where the stack was at the first call, and how much of it may be used.
    base: usize,
    pub room: usize,
    fuel: u32,
    /// When a script has to have ended.
    pub until: Option<Instant>,
    /// How much memory the process may have.
    pub most: usize,
    looks: u32,
    pub stopped: bool,
    /// What `new` was used with, for functions of the program.
    pub new_target: Value,
    regexes: HashMap<(Str, Str), Rc<Regex>, std::hash::BuildHasherDefault<TextHash>>,
    templates: HashMap<(usize, u32), ObjRc>,
    /// Promises that failed and that nobody listens to.
    pub unheard: Vec<ObjRc>,
    pub modules: HashMap<String, Rc<super::module::Module>>,
    pub loader: Option<Loader>,
    /// What `console` tells.
    pub log: Option<Rc<dyn Fn(&mut Interp, &str, &[Value])>>,
    pub random: Cell<u64>,
    /// How far the time that scripts see is before that of the clock, in
    /// milliseconds.
    pub ahead: f64,
}

#[derive(Default)]
pub struct TextHash(std::collections::hash_map::DefaultHasher);

impl std::hash::Hasher for TextHash {
    fn finish(&self) -> u64 {
        self.0.finish()
    }
    fn write(&mut self, b: &[u8]) {
        self.0.write(b);
    }
}

impl std::hash::Hash for Str {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        (**self).hash(h);
    }
}

impl Eq for Str {}

const STEPS: u32 = 1 << 14;

impl Default for Interp {
    fn default() -> Interp {
        Interp::new()
    }
}

impl Interp {
    pub fn new() -> Interp {
        let alive = Alive::new();
        let object = make(Kind::Plain, "Object", None);
        let plain = || make(Kind::Plain, "Object", Some(object.clone()));
        let nothing: Rc<NativeFn> = Rc::new(|_, _, _| Ok(Value::Undef));
        let function = make(Kind::Native(nothing), "Function", Some(object.clone()));
        let array = make(Kind::Array(Vec::new()), "Array", Some(object.clone()));
        let iterator = plain();
        let walk = || make(Kind::Plain, "Object", Some(iterator.clone()));
        let p = Protos {
            array_walk: walk(),
            string_walk: walk(),
            map_walk: walk(),
            set_walk: walk(),
            generator: walk(),
            string: make(Kind::Boxed("".into()), "String", Some(object.clone())),
            number: make(Kind::Boxed(0.0.into()), "Number", Some(object.clone())),
            boolean: make(Kind::Boxed(false.into()), "Boolean", Some(object.clone())),
            symbol: plain(),
            bigint: plain(),
            error: plain(),
            errors: Vec::new(),
            arguments: plain(),
            async_generator: plain(),
            promise: plain(),
            regexp: plain(),
            date: plain(),
            map: plain(),
            set: plain(),
            array_values: plain(),
            walk_next: plain(),
            generator_next: plain(),
            has_instance: None,
            bound: Key::symbol("#bound"),
            iterator: iterator.clone(),
            array,
            function,
            object: object.clone(),
        };
        let global = make(Kind::Plain, "global", Some(object));
        let mut it = Interp { global, p, lets: Props::default(), jobs: VecDeque::new(), pool: Vec::new(), base: 0, room: 700 << 10, fuel: STEPS, until: None, most: usize::MAX, looks: 0, stopped: false, new_target: Value::Undef, regexes: HashMap::default(), templates: HashMap::new(), unheard: Vec::new(), modules: HashMap::new(), loader: None, log: None, random: Cell::new(0), ahead: 0.0, _alive: alive };
        super::lib_core::setup(&mut it);
        super::lib_text::setup(&mut it);
        super::lib_data::setup(&mut it);
        it
    }

    // -- Running scripts

    /// Runs a script, and what it leaves to be done; the value is that of
    /// its last expression.
    pub fn eval(&mut self, text: &str, name: &str) -> R {
        let r = self.run_script(text, name, true);
        self.run_jobs();
        r
    }

    pub fn run_script(&mut self, text: &str, name: &str, value: bool) -> R {
        let source = Rc::new(Source { name: name.into(), text: text.into() });
        let code = super::parse::script(text, false).and_then(|f| super::compile::script(&f, source, value));
        let code = match code {
            Ok(c) => c,
            Err(w) => return Err(self.syntax_error(&w, name)),
        };
        let c = Rc::new(Closure { code, ups: Box::new([]), home: None, fields: Default::default() });
        self.outermost(|it| {
            let f = it.enter(&c, Value::Undef, &[], None, &Value::Undef);
            it.run(f)
        })
    }

    pub fn syntax_error(&mut self, w: &super::parse::Wrong, name: &str) -> Value {
        let e = self.error("SyntaxError", &w.0);
        self.note(&e, &format!("{name}:{}", w.1));
        e
    }

    /// Remembers where the stack begins.
    pub fn outermost<T>(&mut self, f: impl FnOnce(&mut Interp) -> T) -> T {
        let here = 0u8;
        let old = self.base;
        if old == 0 {
            self.base = std::ptr::from_ref(&here) as usize;
            put_off(self.base.saturating_sub(self.room / 2));
        }
        let r = f(self);
        if old == 0 {
            drop_later();
            put_off(0);
        }
        self.base = old;
        r
    }

    /// Does what waits to be done after a script.
    pub fn run_jobs(&mut self) {
        while let Some(j) = self.jobs.pop_front() {
            if self.stopped {
                self.jobs.clear();
                return;
            }
            self.outermost(|it| it.job(j));
        }
    }

    fn job(&mut self, j: Job) {
        match j {
            Job::Then(f, v, next, ok) => {
                let r = if f.is_callable() { self.call(&f, &Value::Undef, &[v]) } else if ok { Ok(v) } else { Err(v) };
                match (r, next) {
                    (Ok(v), Some(p)) => self.resolve(&p, v),
                    (Err(e), Some(p)) => self.reject(&p, e),
                    _ => {}
                }
            }
            Job::Go(o, i) => self.go_on(o, i),
            Job::Follow(v, then, p) => {
                let (a, b) = self.settlers(&p);
                if let Err(e) = self.call(&then, &v, &[a, b.clone()]) {
                    let _ = self.call(&b, &Value::Undef, &[e]);
                }
            }
            Job::Call(f, args) => {
                if let Err(e) = self.call(&f, &Value::Undef, &args) {
                    self.report(&e);
                }
            }
        }
    }

    /// Tells of a failure that nobody dealt with.
    pub fn report(&mut self, e: &Value) {
        if let Some(l) = self.log.clone() {
            let t = self.describe(e);
            l(self, "uncaught", &[t.into()]);
        }
    }

    /// A failure as text, with where it happened.
    pub fn describe(&mut self, e: &Value) -> String {
        if let Value::Obj(o) = e {
            if matches!(o.borrow().kind, Kind::Error) {
                let head = e.to_str();
                let stack = o.borrow().props.get(key::STACK).map(|p| p.1.to_str()).unwrap_or_default();
                let at = stack.find("\n    at ").map_or("", |i| &stack[i..]);
                return head + at;
            }
        }
        e.to_str()
    }

    // -- Calls

    #[inline]
    fn deep(&mut self) -> R<()> {
        let here = 0u8;
        if self.base != 0 && (std::ptr::from_ref(&here) as usize).abs_diff(self.base) > self.room {
            return Err(self.error("RangeError", "Maximum call stack size exceeded"));
        }
        self.tick()
    }

    /// One step more; now and then the clock is looked at.
    #[inline]
    fn tick(&mut self) -> R<()> {
        self.fuel -= 1;
        if self.fuel == 0 {
            self.fuel = STEPS;
            if self.until.is_some_and(|t| Instant::now() > t) {
                self.stopped = true;
            }
            drop_later();
            crate::util::stop::now();
            self.looks += 1;
            if self.looks % 8 == 0 && self.most != usize::MAX && crate::util::memory() > self.most {
                self.stopped = true;
            }
        }
        if self.stopped {
            return Err(self.error("RangeError", "The script ran for too long or took too much memory"));
        }
        Ok(())
    }

    pub fn call(&mut self, f: &Value, this: &Value, args: &[Value]) -> R {
        let Value::Obj(o) = f else { return Err(self.type_error(&format!("{} is not a function", f.text()))) };
        if self.base == 0 {
            return self.outermost(|it| it.call_obj(o, this, args));
        }
        self.call_obj(o, this, args)
    }

    fn call_obj(&mut self, o: &ObjRc, this: &Value, args: &[Value]) -> R {
        enum What {
            Func(Rc<Closure>),
            Native(Rc<NativeFn>),
            Proxy(ObjRc, ObjRc),
        }
        let w = match &o.borrow().kind {
            Kind::Func(c) => What::Func(c.clone()),
            Kind::Native(n) => What::Native(n.clone()),
            Kind::Proxy(t, h) if t.borrow().is_callable() => What::Proxy(t.clone(), h.clone()),
            _ => {
                let t = format!("{} is not a function", Value::Obj(o.clone()).text());
                return Err(self.type_error(&t));
            }
        };
        match w {
            What::Func(c) => {
                if c.code.class.is_some() {
                    return Err(self.type_error(&format!("Class constructor {} cannot be invoked without 'new'", c.code.name.map_or("".into(), Key::text))));
                }
                self.deep()?;
                let f = self.enter(&c, this.clone(), args, Some(o), &Value::Undef);
                self.begin(f, o)
            }
            What::Native(n) => {
                self.deep()?;
                n(self, this, args)
            }
            What::Proxy(t, h) => match self.trap(&h, key::APPLY)? {
                Some(f) => {
                    let l = self.array(args.to_vec());
                    self.call(&f, &h.into(), &[t.into(), this.clone(), l])
                }
                None => self.call_obj(&t, this, args),
            },
        }
    }

    pub fn is_constructor(&self, v: &Value) -> bool {
        let Value::Obj(o) = v else { return false };
        match &o.borrow().kind {
            Kind::Func(c) => !(c.code.arrow || c.code.is_async || c.code.generator || c.code.method && c.code.class.is_none()),
            Kind::Native(_) => o.borrow().props.get(key::PROTOTYPE).is_some() || o.borrow().props.get(self.p.bound).is_some_and(|b| self.is_constructor(b.1)),
            Kind::Proxy(t, _) => self.is_constructor(&t.clone().into()),
            _ => false,
        }
    }

    /// `new f(…)`.
    pub fn construct(&mut self, f: &Value, args: &[Value], target: &Value) -> R {
        if !self.is_constructor(f) {
            return Err(self.type_error(&format!("{} is not a constructor", f.text())));
        }
        if self.base == 0 {
            return self.outermost(|it| it.construct(f, args, target));
        }
        let Value::Obj(o) = f else { return Ok(Value::Undef) };
        enum What {
            Func(Rc<Closure>),
            Native(Rc<NativeFn>),
            Proxy(ObjRc, ObjRc),
        }
        let w = match &o.borrow().kind {
            Kind::Func(c) => What::Func(c.clone()),
            Kind::Proxy(t, h) => What::Proxy(t.clone(), h.clone()),
            Kind::Native(n) => What::Native(n.clone()),
            _ => return Ok(Value::Undef),
        };
        self.deep()?;
        match w {
            What::Func(c) if c.code.class == Some(Ctor::Derived) => {
                let f = self.enter(&c, Value::Hole, args, Some(o), target);
                let r = self.run(f)?;
                if let Value::Obj(_) = r { Ok(r) } else { Err(self.type_error("Derived constructors may only return object or undefined")) }
            }
            What::Func(c) => {
                let p = match self.get(target, key::PROTOTYPE)? {
                    Value::Obj(p) => p,
                    _ => self.p.object.clone(),
                };
                let this = Value::Obj(make(Kind::Plain, "Object", Some(p)));
                if c.code.class.is_some() {
                    self.fields(&this, &c)?;
                }
                let f = self.enter(&c, this.clone(), args, Some(o), target);
                let r = self.run(f)?;
                Ok(if let Value::Obj(_) = r { r } else { this })
            }
            What::Native(n) => {
                self.new_target = target.clone();
                let r = n(self, &Value::Undef, args);
                self.new_target = Value::Undef;
                let r = r?;
                if let (Value::Obj(r), false) = (&r, same(f, target)) {
                    if let Value::Obj(p) = self.get(target, key::PROTOTYPE)? {
                        r.borrow_mut().proto = Some(p);
                    }
                }
                Ok(r)
            }
            What::Proxy(t, h) => match self.trap(&h, key::CONSTRUCT)? {
                Some(f) => {
                    let l = self.array(args.to_vec());
                    let r = self.call(&f, &h.into(), &[t.into(), l, target.clone()])?;
                    if let Value::Obj(_) = r { Ok(r) } else { Err(self.type_error("proxy [[Construct]] must return an object")) }
                }
                None => {
                    let t = Value::Obj(t);
                    let target = if same(f, target) { &t } else { target };
                    self.construct(&t, args, target)
                }
            },
        }
    }

    /// Gives an object the fields of its class.
    fn fields(&mut self, this: &Value, c: &Closure) -> R<()> {
        let n = c.fields.borrow().len();
        for i in 0..n {
            let (k, f) = c.fields.borrow()[i].clone();
            let v = if f.is_undef() { f } else { self.call(&f, this, &[])? };
            if let Value::Obj(o) = this {
                let k = self.key(&k)?;
                self.define(o, k, OPEN, v)?;
            }
        }
        Ok(())
    }

    /// Prepares a call.
    fn enter(&mut self, c: &Rc<Closure>, this: Value, args: &[Value], callee: Option<&ObjRc>, target: &Value) -> Frame {
        let code = &c.code;
        let mut v = self.pool.pop().unwrap_or_default();
        v.reserve(code.locals as usize + code.deep as usize);
        v.extend(args.iter().take(code.params as usize).cloned());
        v.resize(code.locals as usize, Value::Undef);
        if let Some((s, from)) = code.rest_at {
            v[s as usize] = self.array(args.get(from as usize..).unwrap_or(&[]).to_vec());
        }
        if let Some(s) = code.args_at {
            let o = make(Kind::Array(args.to_vec()), "Arguments", Some(self.p.arguments.clone()));
            if let (false, Some(f)) = (code.strict, callee) {
                o.borrow_mut().props.push(key::CALLEE, QUIET, f.clone().into());
            }
            v[s as usize] = o.into();
        }
        if let Some(s) = code.this_at {
            v[s as usize] = match this {
                Value::Obj(_) => this,
                _ if code.strict => this,
                Value::Undef | Value::Null => self.global.clone().into(),
                this => self.to_object(&this).map_or(Value::Undef, Value::Obj),
            };
        }
        if let (Some(s), Some(f)) = (code.self_at, callee) {
            v[s as usize] = f.clone().into();
        }
        if let (Some(s), Some(h)) = (code.home_at, &c.home) {
            v[s as usize] = h.clone().into();
        }
        if let Some(s) = code.target_at {
            v[s as usize] = target.clone();
        }
        for s in &code.wrap {
            let x = std::mem::take(&mut v[*s as usize]);
            v[*s as usize] = Value::Cell(Rc::new(RefCell::new(x)));
        }
        Frame { closure: c.clone(), pc: 0, v, started: false, leaving: None, promise: None }
    }

    /// Starts a call: functions that wait answer with an object first.
    fn begin(&mut self, mut f: Frame, callee: &ObjRc) -> R {
        let code = &f.closure.code;
        match (code.generator, code.is_async) {
            (false, false) => self.run(f),
            (true, wait) => {
                let p = self.get(&callee.clone().into(), key::PROTOTYPE)?;
                let p = p.as_obj().cloned().unwrap_or_else(|| if wait { self.p.async_generator.clone() } else { self.p.generator.clone() });
                let kind = if wait { Kind::Own(Rc::new(Stream { frame: RefCell::new(Some(Box::new(f))), queue: Default::default(), busy: Cell::new(false) })) } else { Kind::Frame(Some(Box::new(f))) };
                Ok(make(kind, if wait { "AsyncGenerator" } else { "Generator" }, Some(p)).into())
            }
            (false, true) => {
                let p = self.promise();
                f.promise = Some(p.clone());
                f.started = true;
                self.drive(Box::new(f), None);
                Ok(p.into())
            }
        }
    }

    /// Runs to the end.
    fn run(&mut self, mut f: Frame) -> R {
        let r = self.run_frame(&mut f);
        let mut v = f.v;
        v.clear();
        if self.pool.len() < 64 {
            self.pool.push(v);
        }
        match r? {
            Exit::Return(v) => Ok(v),
            _ => Err(self.type_error("this cannot wait here")),
        }
    }

    fn run_frame(&mut self, f: &mut Frame) -> R<Exit> {
        loop {
            match self.go(f) {
                Ok(x) => return Ok(x),
                Err(e) => {
                    if let Value::Hole = e {
                        if self.catch(f, &e) {
                            continue;
                        }
                        return Ok(Exit::Return(f.leaving.take().unwrap_or_default()));
                    }
                    self.trace(f, &e);
                    if !self.catch(f, &e) {
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Goes on where the failure is dealt with, if it is.
    fn catch(&mut self, f: &mut Frame, e: &Value) -> bool {
        if self.stopped {
            return false;
        }
        let (at, leaving) = (f.pc as u32 - 1, matches!(e, Value::Hole));
        let code = &f.closure.code;
        let Some(h) = code.handlers.iter().find(|h| h.from <= at && at < h.to && (h.always || !leaving)) else { return false };
        f.v.truncate(code.locals as usize + h.depth as usize);
        f.v.push(e.clone());
        f.pc = h.target as usize;
        true
    }

    /// Adds a line to where a failure came from.
    fn trace(&mut self, f: &Frame, e: &Value) {
        let Value::Obj(o) = e else { return };
        if !matches!(o.borrow().kind, Kind::Error) {
            return;
        }
        let code = &f.closure.code;
        let Some(s) = &code.source else { return };
        let at = code.places.partition_point(|p| p.0 < f.pc as u32);
        let at = if at == 0 { code.from } else { code.places[at - 1].1 as usize };
        let line = super::parse::line_of(s.text.as_bytes(), at);
        let name = code.name.map_or("<anonymous>".into(), Key::text);
        self.note(e, &format!("{name} ({}:{line})", s.name));
    }

    fn note(&mut self, e: &Value, at: &str) {
        let Value::Obj(o) = e else { return };
        let mut b = o.borrow_mut();
        let Some(i) = b.props.at(key::STACK) else { return };
        let (_, v) = b.props.slot(i);
        if let Value::Str(s) = v {
            if s.matches("\n    at ").count() < 10 {
                *v = format!("{s}\n    at {at}").into();
            }
        }
    }

    fn unready(&mut self, k: Option<Key>) -> Value {
        match k {
            Some(key::THIS) => self.error("ReferenceError", "Must call super constructor in derived class before accessing 'this' or returning from derived constructor"),
            Some(k) => self.error("ReferenceError", &format!("Cannot access '{}' before initialization", k.text())),
            None => self.error("ReferenceError", "Cannot access a variable before initialization"),
        }
    }

    pub fn global_var(&mut self, k: Key) -> R<Option<Value>> {
        if let Some((_, v)) = self.lets.get(k) {
            if let Value::Hole = v {
                return Err(self.unready(Some(k)));
            }
            return Ok(Some(v.clone()));
        }
        if let Some((_, v)) = self.global.borrow().props.get(k) {
            if !matches!(v, Value::Pair(_)) {
                return Ok(Some(v.clone()));
            }
        }
        let g = self.global.clone();
        self.find(&g, k, &Value::Obj(g.clone()))
    }

    pub fn regex(&mut self, source: &Str, flags: &Str) -> R<Rc<Regex>> {
        let k = (source.clone(), flags.clone());
        if let Some(r) = self.regexes.get(&k) {
            return Ok(r.clone());
        }
        match Regex::new(source, flags) {
            Ok(r) => {
                let r = Rc::new(r);
                if self.regexes.len() > 2000 {
                    self.regexes.clear();
                }
                self.regexes.insert(k, r.clone());
                Ok(r)
            }
            Err(e) => Err(self.error("SyntaxError", &format!("Invalid regular expression: /{source}/{flags}: {e}"))),
        }
    }

    pub fn regexp(&mut self, r: Rc<Regex>) -> Value {
        let o = make(Kind::RegExp(r), "RegExp", Some(self.p.regexp.clone()));
        o.borrow_mut().props.push(key::LAST_INDEX, WRITE, 0.0.into());
        o.into()
    }

    /// What is called, for a message.
    fn name_of_call(&self, f: &Frame, v: &Value) -> String {
        // The operation that put it on the stack, when it is easy to see.
        let ops = &f.closure.code.ops;
        let before = |i: usize| match ops.get(i) {
            Some(Op::FieldKeep(k) | Op::GlobLoad(k)) => Some(k.text()),
            _ => None,
        };
        let n = match ops.get(f.pc - 1) {
            Some(Op::Call(n)) => *n as usize,
            _ => return v.to_str(),
        };
        let mut i = f.pc - 1;
        for _ in 0..n {
            i = i.saturating_sub(1);
            if !matches!(ops.get(i), Some(Op::Const(_) | Op::Int(_) | Op::Load(_) | Op::CellLoad(_) | Op::UpLoad(_) | Op::GlobLoad(_) | Op::Fn(_) | Op::Null | Op::True | Op::False | Op::Undef | Op::LoadField(..))) {
                return v.to_str();
            }
        }
        before(i.saturating_sub(1)).map_or(v.to_str(), |s| s.to_string())
    }

    fn closure(&mut self, f: &Frame, code: &Rc<Code>, home: Option<ObjRc>) -> ObjRc {
        let ups = code.ups.iter().map(|(local, i)| {
            if !*local {
                return f.closure.ups[*i as usize].clone();
            }
            match &f.v[*i as usize] {
                Value::Cell(c) => c.clone(),
                _ => Rc::default(),
            }
        });
        let c = Closure { code: code.clone(), ups: ups.collect(), home, fields: Default::default() };
        let o = make(Kind::Func(Rc::new(c)), "Function", Some(self.p.function.clone()));
        o.borrow_mut().lazy = true;
        o
    }

    #[allow(clippy::cognitive_complexity)]
    fn go(&mut self, f: &mut Frame) -> R<Exit> {
        let closure = f.closure.clone();
        let code = &*closure.code;
        let ops = &code.ops[..];
        macro_rules! pop {
            () => {
                f.v.pop().unwrap_or_default()
            };
        }
        macro_rules! push {
            ($v:expr) => {{
                let v = $v;
                f.v.push(v)
            }};
        }
        /// How many lie above, from 0.
        macro_rules! at {
            ($i:expr) => {{
                let n = f.v.len();
                &mut f.v[n - 1 - $i]
            }};
        }
        /// The operation after the one that says how a value was given.
        macro_rules! took {
            ($ok:expr, $k:expr) => {
                if !$ok && code.strict {
                    return Err(self.type_error(&format!("Cannot assign to read only property '{}' of object", $k.text())));
                }
            };
        }
        loop {
            let op = ops[f.pc];
            f.pc += 1;
            match op {
                Op::Nop => {}
                Op::Const(i) => push!(code.consts[i as usize].clone()),
                Op::Int(i) => push!(Value::Num(i as f64)),
                Op::Undef => push!(Value::Undef),
                Op::Null => push!(Value::Null),
                Op::True => push!(Value::Bool(true)),
                Op::False => push!(Value::Bool(false)),
                Op::Hole => push!(Value::Hole),
                Op::Pop => {
                    f.v.pop();
                }
                Op::Pop2 => {
                    f.v.pop();
                    f.v.pop();
                }
                Op::Dup => push!(at!(0).clone()),
                Op::Dup2 => {
                    push!(at!(1).clone());
                    push!(at!(1).clone());
                }
                Op::Swap => {
                    let n = f.v.len();
                    f.v.swap(n - 1, n - 2);
                }
                Op::Load(s) => push!(f.v[s as usize].clone()),
                Op::LoadChk(s) => {
                    let v = f.v[s as usize].clone();
                    if let Value::Hole = v {
                        return Err(self.unready((code.this_at == Some(s)).then_some(key::THIS)));
                    }
                    push!(v);
                }
                Op::Store(s) => {
                    let v = pop!();
                    f.v[s as usize] = v;
                }
                Op::StoreChk(s) => {
                    if let Value::Hole = f.v[s as usize] {
                        return Err(self.unready(None));
                    }
                    let v = pop!();
                    f.v[s as usize] = v;
                }
                Op::Enter(s, hole) => f.v[s as usize] = if hole { Value::Hole } else { Value::Undef },
                Op::Again(_) => {}
                Op::CellLoad(s) => {
                    let v = if let Value::Cell(c) = &f.v[s as usize] { c.borrow().clone() } else { Value::Undef };
                    push!(v);
                }
                Op::CellLoadChk(s) => {
                    let v = if let Value::Cell(c) = &f.v[s as usize] { c.borrow().clone() } else { Value::Hole };
                    if let Value::Hole = v {
                        return Err(self.unready((code.this_at == Some(s)).then_some(key::THIS)));
                    }
                    push!(v);
                }
                Op::CellStore(s) => {
                    let v = pop!();
                    if let Value::Cell(c) = &f.v[s as usize] {
                        *c.borrow_mut() = v;
                    }
                }
                Op::CellStoreChk(s) => {
                    let v = pop!();
                    if let Value::Cell(c) = &f.v[s as usize] {
                        if let Value::Hole = *c.borrow() {
                            return Err(self.unready(None));
                        }
                        *c.borrow_mut() = v;
                    }
                }
                Op::CellNew(s, hole) => f.v[s as usize] = Value::Cell(Rc::new(RefCell::new(if hole { Value::Hole } else { Value::Undef }))),
                Op::CellAgain(s) => {
                    let v = if let Value::Cell(c) = &f.v[s as usize] { c.borrow().clone() } else { Value::Undef };
                    f.v[s as usize] = Value::Cell(Rc::new(RefCell::new(v)));
                }
                Op::UpLoad(i) => {
                    let v = closure.ups[i as usize].borrow().clone();
                    push!(v);
                }
                Op::UpLoadChk(i) => {
                    let v = closure.ups[i as usize].borrow().clone();
                    if let Value::Hole = v {
                        return Err(self.unready(code.names.get(i as usize).copied()));
                    }
                    push!(v);
                }
                Op::UpStore(i) => {
                    let v = pop!();
                    *closure.ups[i as usize].borrow_mut() = v;
                }
                Op::UpStoreChk(i) => {
                    if let Value::Hole = *closure.ups[i as usize].borrow() {
                        return Err(self.unready(None));
                    }
                    let v = pop!();
                    *closure.ups[i as usize].borrow_mut() = v;
                }
                Op::GlobLoad(key::THIS) => push!(if code.module.is_some() { Value::Undef } else { self.global.clone().into() }),
                Op::GlobLoad(k) => match self.global_var(k)? {
                    Some(v) => push!(v),
                    None => return Err(self.error("ReferenceError", &format!("{} is not defined", k.text()))),
                },
                Op::GlobSoft(k) => push!(self.global_var(k)?.unwrap_or_default()),
                Op::GlobStore(k, strict) => {
                    let v = pop!();
                    if let Some(i) = self.lets.at(k) {
                        let (flags, old) = self.lets.slot(i);
                        if let Value::Hole = old {
                            return Err(self.unready(Some(k)));
                        }
                        if *flags == 0 {
                            return Err(self.type_error("Assignment to constant variable."));
                        }
                        *old = v;
                    } else {
                        {
                            let mut g = self.global.borrow_mut();
                            if let Some(i) = g.props.at(k) {
                                let (flags, old) = g.props.slot(i);
                                if *flags & WRITE != 0 && !matches!(old, Value::Pair(_)) {
                                    *old = v;
                                    continue;
                                }
                            }
                        }
                        let g = self.global.clone();
                        if strict && !self.has(&g, k)? {
                            return Err(self.error("ReferenceError", &format!("{} is not defined", k.text())));
                        }
                        took!(self.put(&g.into(), k, v)?, k);
                    }
                }
                Op::GlobVar(k) => {
                    let g = self.global.clone();
                    if self.own(&g, k)?.is_none() {
                        g.borrow_mut().props.push(k, WRITE | LIST, Value::Undef);
                    }
                }
                Op::GlobLet(k, constant) => {
                    if self.lets.get(k).is_some() {
                        return Err(self.error("SyntaxError", &format!("Identifier '{}' has already been declared", k.text())));
                    }
                    self.lets.push(k, !constant as u8, Value::Hole);
                }
                Op::GlobInit(k) => {
                    let v = pop!();
                    match self.lets.at(k) {
                        Some(i) => *self.lets.slot(i).1 = v,
                        None => {
                            let g = self.global.clone();
                            self.put(&g.into(), k, v)?;
                        }
                    }
                }
                Op::ConstSet(_) => return Err(self.type_error("Assignment to constant variable.")),
                Op::WithGet(k, s) | Op::WithSet(k, s) => {
                    let o = f.v[s as usize].clone();
                    let mut has = match &o {
                        Value::Obj(r) => self.has(r, k)?,
                        _ => false,
                    };
                    if has {
                        let u = self.get(&o, UNSCOPABLES)?;
                        if let Value::Obj(_) = u {
                            has = !self.get(&u, k)?.truthy();
                        }
                    }
                    if has {
                        if let Op::WithGet(..) = op {
                            push!(self.get(&o, k)?);
                        } else {
                            let v = pop!();
                            self.put(&o, k, v)?;
                        }
                    } else {
                        f.pc += 1;
                    }
                }
                Op::WithJump(t) => f.pc = t as usize,
                Op::Field(k) => {
                    let o = pop!();
                    push!(self.get(&o, k)?);
                }
                Op::LoadField(s, k) => {
                    let v = match &f.v[s as usize] {
                        o @ Value::Obj(r) => self.get_from(r, k, o)?,
                        o => self.get(o, k)?,
                    };
                    push!(v);
                }
                Op::FieldKeep(k) => {
                    let o = at!(0).clone();
                    push!(self.get(&o, k)?);
                }
                Op::SetField(k) => {
                    let v = pop!();
                    let o = pop!();
                    took!(self.put(&o, k, v.clone())?, k);
                    push!(v);
                }
                Op::SetFieldPop(k) => {
                    let v = pop!();
                    let o = pop!();
                    took!(self.put(&o, k, v)?, k);
                }
                Op::Elem => {
                    let k = pop!();
                    let o = pop!();
                    push!(self.elem(&o, &k)?);
                }
                Op::ElemKeep => {
                    let k = pop!();
                    let o = at!(0).clone();
                    push!(self.elem(&o, &k)?);
                }
                Op::SetElem | Op::SetElemPop => {
                    let v = pop!();
                    let k = pop!();
                    let o = pop!();
                    if let Op::SetElem = op {
                        self.set_elem(&o, &k, v.clone(), code.strict)?;
                        push!(v);
                    } else {
                        self.set_elem(&o, &k, v, code.strict)?;
                    }
                }
                Op::Priv(k) | Op::PrivKeep(k) => {
                    let o = if let Op::Priv(_) = op { pop!() } else { at!(0).clone() };
                    let v = match &o {
                        Value::Obj(r) if !matches!(r.borrow().kind, Kind::Proxy(..)) => self.find(r, k, &o)?,
                        _ => None,
                    };
                    match v {
                        Some(v) => push!(v),
                        None => return Err(self.type_error(&format!("Cannot read private member {} from an object whose class did not declare it", k.text()))),
                    }
                }
                Op::SetPriv(k) => {
                    let v = pop!();
                    let o = pop!();
                    let ok = match &o {
                        Value::Obj(r) if !matches!(r.borrow().kind, Kind::Proxy(..)) => self.has(r, k)?,
                        _ => false,
                    };
                    if !ok {
                        return Err(self.type_error(&format!("Cannot write private member {} to an object whose class did not declare it", k.text())));
                    }
                    self.put(&o, k, v.clone())?;
                    push!(v);
                }
                Op::HasPriv(k) => {
                    let o = pop!();
                    let Value::Obj(r) = &o else { return Err(self.type_error("Cannot use 'in' operator to search for a private member in a value that is no object")) };
                    push!((!matches!(r.borrow().kind, Kind::Proxy(..)) && self.has(r, k)?).into());
                }
                Op::DelField(_) | Op::DelElem => {
                    let k = if let Op::DelField(k) = op { k } else { let k = pop!(); self.key(&k)? };
                    let o = pop!();
                    if o.is_nullish() {
                        return Err(self.type_error("Cannot convert undefined or null to object"));
                    }
                    let ok = match &o {
                        Value::Obj(r) => self.delete(r, k)?,
                        _ => true,
                    };
                    if !ok && code.strict {
                        return Err(self.type_error(&format!("Cannot delete property '{}' of object", k.text())));
                    }
                    push!(ok.into());
                }
                Op::SuperGet => {
                    let k = pop!();
                    let home = pop!();
                    let this = pop!();
                    let k = self.key(&k)?;
                    let p = home.as_obj().and_then(|h| h.borrow().proto.clone());
                    push!(match p {
                        Some(p) => self.get_from(&p, k, &this)?,
                        None => Value::Undef,
                    });
                }
                Op::SuperSet => {
                    let v = pop!();
                    let k = pop!();
                    let home = pop!();
                    let this = pop!();
                    let k = self.key(&k)?;
                    let p = home.as_obj().and_then(|h| h.borrow().proto.clone());
                    if let Value::Obj(to) = &this {
                        match p {
                            Some(p) => self.put_from(&p, to, k, v.clone())?,
                            None => self.put(&this, k, v.clone())?,
                        };
                    }
                    push!(v);
                }
                Op::Call(n) => {
                    let from = f.v.len() - n as usize;
                    let r = {
                        let (head, args) = f.v.split_at(from);
                        match &head[from - 1] {
                            Value::Obj(o) if o.borrow().is_callable() => self.call_obj(o, &head[from - 2], args),
                            v => {
                                let t = format!("{} is not a function", self.name_of_call(f, v));
                                Err(self.type_error(&t))
                            }
                        }
                    }?;
                    f.v.truncate(from - 1);
                    *at!(0) = r;
                }
                Op::CallList => {
                    let l = pop!();
                    let g = pop!();
                    let this = pop!();
                    let l = self.items(&l)?;
                    push!(self.call(&g, &this, &l)?);
                }
                Op::New(n) => {
                    let from = f.v.len() - n as usize;
                    let r = {
                        let (head, args) = f.v.split_at(from);
                        self.construct(&head[from - 1], args, &head[from - 1])?
                    };
                    f.v.truncate(from);
                    *at!(0) = r;
                }
                Op::NewList => {
                    let l = pop!();
                    let g = pop!();
                    let l = self.items(&l)?;
                    push!(self.construct(&g, &l, &g)?);
                }
                Op::SuperCall => {
                    let l = pop!();
                    let target = pop!();
                    let g = pop!();
                    let p = g.as_obj().and_then(|g| g.borrow().proto.clone()).map_or(Value::Null, Value::Obj);
                    let l = self.items(&l)?;
                    if !self.is_constructor(&p) {
                        return Err(self.type_error(&format!("Super constructor {} of anonymous class is not a constructor", p.text())));
                    }
                    push!(self.construct(&p, &l, &target)?);
                }
                Op::Fields => {
                    let g = pop!();
                    let this = pop!();
                    let c = g.as_obj().and_then(|g| if let Kind::Func(c) = &g.borrow().kind { Some(c.clone()) } else { None });
                    if let Some(c) = c {
                        self.fields(&this, &c)?;
                    }
                }
                Op::Bin(b) => {
                    let y = pop!();
                    let x = at!(0);
                    if let (Value::Num(p), Value::Num(q)) = (&*x, &y) {
                        let (p, q) = (*p, *q);
                        *x = match b {
                            Bin::Lt => (p < q).into(),
                            Bin::Gt => (p > q).into(),
                            Bin::Le => (p <= q).into(),
                            Bin::Ge => (p >= q).into(),
                            Bin::Eq | Bin::Seq => (p == q).into(),
                            Bin::Ne | Bin::Sne => (p != q).into(),
                            Bin::In | Bin::InstanceOf => self.binary(b, &Value::Num(p), &y)?,
                            b => Value::Num(number(b, p, q)),
                        };
                    } else {
                        let x = std::mem::take(x);
                        *at!(0) = self.binary(b, &x, &y)?;
                    }
                }
                Op::Neg => {
                    let x = at!(0);
                    if let Value::Num(n) = x {
                        *n = -*n;
                    } else {
                        let x = pop!();
                        push!(match self.numeric(&x)? {
                            Value::BigInt(b) => Value::BigInt(Rc::new(b.neg())),
                            v => Value::Num(-v.to_num()),
                        });
                    }
                }
                Op::Plus => {
                    if !matches!(at!(0), Value::Num(_)) {
                        let x = pop!();
                        push!(self.to_number(&x)?.into());
                    }
                }
                Op::Not => {
                    let x = at!(0);
                    *x = (!x.truthy()).into();
                }
                Op::BitNot => {
                    let x = pop!();
                    push!(match self.numeric(&x)? {
                        Value::BigInt(b) => Value::BigInt(Rc::new(b.not())),
                        v => Value::Num(!int32(v.to_num()) as f64),
                    });
                }
                Op::Typeof => {
                    let x = at!(0);
                    *x = x.type_of().into();
                }
                Op::Inc | Op::Dec => {
                    let d = if let Op::Inc = op { 1.0 } else { -1.0 };
                    let x = at!(0);
                    if let Value::Num(n) = x {
                        *n += d;
                    } else {
                        let x = pop!();
                        push!(match self.numeric(&x)? {
                            Value::BigInt(b) => Value::BigInt(Rc::new(b.add(&crate::js::bigint::BigInt::from_i64(d as i64)))),
                            v => Value::Num(v.to_num() + d),
                        });
                    }
                }
                Op::Numeric => {
                    if !matches!(at!(0), Value::Num(_)) {
                        let x = pop!();
                        push!(self.numeric(&x)?);
                    }
                }
                Op::ToKey => {
                    if !matches!(at!(0), Value::Num(_) | Value::Str(_) | Value::Sym(_)) {
                        let x = pop!();
                        push!(self.key(&x)?.value());
                    }
                }
                Op::Template(n) => {
                    let from = f.v.len() - n as usize;
                    let mut s = Str::from("");
                    for i in from..f.v.len() {
                        let t = match &f.v[i] {
                            Value::Str(t) => t.clone(),
                            v => {
                                let v = v.clone();
                                self.to_text(&v)?
                            }
                        };
                        s = s.join(&t);
                    }
                    f.v.truncate(from);
                    push!(s.into());
                }
                Op::Jump(t) => {
                    if t as usize <= f.pc {
                        self.tick()?;
                    }
                    f.pc = t as usize;
                }
                Op::JumpF(t) => {
                    if !pop!().truthy() {
                        f.pc = t as usize;
                    }
                }
                Op::JumpT(t) => {
                    if pop!().truthy() {
                        if t as usize <= f.pc {
                            self.tick()?;
                        }
                        f.pc = t as usize;
                    }
                }
                Op::KeepF(t) => if at!(0).truthy() { f.v.pop(); } else { f.pc = t as usize },
                Op::KeepT(t) => if at!(0).truthy() { f.pc = t as usize } else { f.v.pop(); },
                Op::KeepThere(t) => if at!(0).is_nullish() { f.v.pop(); } else { f.pc = t as usize },
                Op::KeepSet(t) => if at!(0).is_undef() { f.v.pop(); } else { f.pc = t as usize },
                Op::Short(t) => {
                    let x = at!(0);
                    if x.is_nullish() {
                        *x = Value::Undef;
                        f.pc = t as usize;
                    }
                }
                Op::Short2(t) => {
                    if at!(0).is_nullish() {
                        f.v.pop();
                        *at!(0) = Value::Undef;
                        f.pc = t as usize;
                    }
                }
                Op::Unless(b, t) => {
                    let y = pop!();
                    let x = pop!();
                    let ok = if let (Value::Num(p), Value::Num(q)) = (&x, &y) {
                        match b {
                            Bin::Lt => p < q,
                            Bin::Gt => p > q,
                            Bin::Le => p <= q,
                            Bin::Ge => p >= q,
                            Bin::Eq | Bin::Seq => p == q,
                            _ => p != q,
                        }
                    } else {
                        self.binary(b, &x, &y)?.truthy()
                    };
                    if !ok {
                        f.pc = t as usize;
                    }
                }
                Op::Array(n) => {
                    let from = f.v.len() - n as usize;
                    let l: Vec<Value> = f.v.drain(from..).collect();
                    push!(self.array(l));
                }
                Op::Push | Op::PushHole => {
                    let v = if let Op::Push = op { pop!() } else { Value::Hole };
                    if let Value::Obj(o) = at!(0) {
                        if let Kind::Array(a) = &mut o.borrow_mut().kind {
                            a.push(v);
                        }
                    }
                }
                Op::PushAll => {
                    let v = pop!();
                    let l = self.list(&v)?;
                    if let Value::Obj(o) = at!(0) {
                        if let Kind::Array(a) = &mut o.borrow_mut().kind {
                            a.extend(l);
                        }
                    }
                }
                Op::Object => push!(self.object().into()),
                Op::Put(k) => {
                    let v = pop!();
                    if let Value::Obj(o) = at!(0) {
                        o.borrow_mut().props.put(k, OPEN, v);
                    }
                }
                Op::PutElem => {
                    let v = pop!();
                    let k = pop!();
                    let k = self.key(&k)?;
                    self.call_it(&v, k, "");
                    if let Value::Obj(o) = at!(0) {
                        o.borrow_mut().props.put(k, OPEN, v);
                    }
                }
                Op::PutPair(reads) => {
                    let g = pop!();
                    let k = pop!();
                    let k = self.key(&k)?;
                    self.call_it(&g, k, if reads { "get " } else { "set " });
                    if let Value::Obj(o) = at!(0) {
                        pair(o, k, reads, g, OPEN & !WRITE);
                    }
                }
                Op::PutAll => {
                    let v = pop!();
                    let Value::Obj(o) = at!(0).clone() else { continue };
                    self.copy(&o, &v, &[])?;
                }
                Op::PutProto => {
                    let v = pop!();
                    if let Value::Obj(o) = at!(0) {
                        match v {
                            Value::Obj(p) => o.borrow_mut().proto = Some(p),
                            Value::Null => o.borrow_mut().proto = None,
                            _ => {}
                        }
                    }
                }
                Op::Rest(n) => {
                    let from = f.v.len() - n as usize;
                    let keys: Vec<Value> = f.v.drain(from..).collect();
                    let keys = keys.iter().map(|k| self.key(k)).collect::<R<Vec<Key>>>()?;
                    let v = pop!();
                    let o = self.object();
                    self.copy(&o, &v, &keys)?;
                    push!(o.into());
                }
                Op::Fn(i) => {
                    let c = self.closure(f, &code.codes[i as usize], None);
                    push!(c.into());
                }
                Op::FnAt(i, back) => {
                    let home = at!(back as usize).as_obj().cloned();
                    let c = self.closure(f, &code.codes[i as usize], home);
                    push!(c.into());
                }
                Op::Class(i, derived) => {
                    let (mut up, mut p) = (Some(self.p.function.clone()), Some(self.p.object.clone()));
                    if derived {
                        let v = pop!();
                        match &v {
                            Value::Null => p = None,
                            v if self.is_constructor(v) => {
                                up = v.as_obj().cloned();
                                p = match self.get(v, key::PROTOTYPE)? {
                                    Value::Obj(p) => Some(p),
                                    Value::Null => None,
                                    _ => return Err(self.type_error("Class extends value does not have valid prototype property")),
                                };
                            }
                            v => return Err(self.type_error(&format!("Class extends value {} is not a constructor or null", v.text()))),
                        }
                    }
                    let proto = make(Kind::Plain, "Object", p);
                    let c = self.closure(f, &code.codes[i as usize], Some(proto.clone()));
                    {
                        let mut b = c.borrow_mut();
                        (b.lazy, b.proto) = (false, up);
                        b.props.push(key::LENGTH, CHANGE, (code.codes[i as usize].length as usize).into());
                        b.props.push(key::NAME, CHANGE, super::object::name_text(code.codes[i as usize].name));
                        b.props.push(key::PROTOTYPE, 0, proto.clone().into());
                    }
                    proto.borrow_mut().props.push(key::CONSTRUCTOR, QUIET, c.clone().into());
                    push!(c.into());
                    push!(proto.into());
                }
                Op::Member(fixed, what) => {
                    let g = pop!();
                    let k = pop!();
                    let k = self.key(&k)?;
                    self.call_it(&g, k, ["", "get ", "set "][what as usize]);
                    if let Value::Obj(o) = at!(fixed as usize) {
                        if what == 0 { o.borrow_mut().props.put(k, QUIET, g) } else { pair(o, k, what == 1, g, CHANGE) }
                    }
                }
                Op::MemberField => {
                    let g = pop!();
                    let k = pop!();
                    if let Value::Obj(o) = at!(1) {
                        if let Kind::Func(c) = &o.borrow().kind {
                            c.fields.borrow_mut().push((k, g));
                        }
                    }
                }
                Op::StaticField => {
                    let g = pop!();
                    let k = pop!();
                    let c = at!(1).clone();
                    let v = if g.is_undef() { g } else { self.call(&g, &c, &[])? };
                    let k = self.key(&k)?;
                    if let Value::Obj(o) = &c {
                        self.define(o, k, OPEN, v)?;
                    }
                }
                Op::StaticBlock => {
                    let g = pop!();
                    let c = at!(1).clone();
                    self.call(&g, &c, &[])?;
                }
                Op::Regex(i) => {
                    let (s, flags) = &code.regexes[i as usize];
                    let r = self.regex(s, flags)?;
                    push!(self.regexp(r));
                }
                Op::Tagged(i) => {
                    let k = (std::ptr::from_ref(code) as usize, i);
                    let o = match self.templates.get(&k) {
                        Some(o) => o.clone(),
                        None => {
                            let from = i as usize + 1;
                            let n = code.consts[i as usize].to_num() as usize;
                            let Value::Obj(o) = self.array(code.consts[from..from + n].to_vec()) else { continue };
                            let raw = self.array(code.consts[from + n..from + 2 * n].to_vec());
                            if let Value::Obj(r) = &raw {
                                let mut r = r.borrow_mut();
                                (r.closed, r.frozen) = (true, true);
                            }
                            {
                                let mut b = o.borrow_mut();
                                b.props.push(key::RAW, 0, raw);
                                (b.closed, b.frozen) = (true, true);
                            }
                            self.templates.insert(k, o.clone());
                            o
                        }
                    };
                    push!(o.into());
                }
                Op::Throw | Op::Rethrow => return Err(pop!()),
                Op::Return => return Ok(Exit::Return(pop!())),
                Op::Iter => {
                    let v = pop!();
                    let (it, next) = self.iter(&v)?;
                    push!(it);
                    push!(next);
                }
                Op::IterAsync => {
                    let v = pop!();
                    let g = if v.is_nullish() { Value::Undef } else { self.get(&v, ASYNC_ITERATOR)? };
                    if g.is_nullish() {
                        let (it, next) = self.iter(&v)?;
                        let (a, b) = (it.clone(), next.clone());
                        let n = self.native("next", 0, move |it, _, _| match it.iter_next(&a, &b)? {
                            None => Ok(it.iter_result(Value::Undef, true)),
                            Some(v) => {
                                let p = it.promise_of(v);
                                let to = it.promise();
                                let g = it.native("", 1, |it, _, a| Ok(it.iter_result(a[0].clone(), false)));
                                it.then(&p, Then::Call(g.into(), Value::Undef, Some(to.clone())));
                                Ok(to.into())
                            }
                        });
                        push!(it);
                        push!(n.into());
                    } else {
                        let it = self.call(&g, &v, &[])?;
                        let next = self.get(&it, key::NEXT)?;
                        push!(it);
                        push!(next);
                    }
                }
                Op::IterKeys => {
                    let v = pop!();
                    let l = match &v {
                        v if v.is_nullish() => Vec::new(),
                        v => {
                            let o = self.to_object(v)?;
                            self.all_listed(&o)?
                        }
                    };
                    push!(make(Kind::Walk(Walk::List(l.into_iter())), "Iterator", None).into());
                    push!(Value::Hole);
                }
                Op::Next(t) => {
                    let n = f.v.len();
                    let r = if let (Value::Obj(o), Value::Hole) = (&f.v[n - 2], &f.v[n - 1]) {
                        self.walk(o)
                    } else {
                        let (it, next) = (f.v[n - 2].clone(), f.v[n - 1].clone());
                        self.iter_next(&it, &next)
                    };
                    match r {
                        Ok(Some(v)) => push!(v),
                        Ok(None) => {
                            f.v[n - 1] = Value::Undef;
                            f.pc = t as usize;
                        }
                        Err(e) => {
                            f.v[n - 1] = Value::Undef;
                            return Err(e);
                        }
                    }
                }
                Op::NextAsync => {
                    let (it, next) = (at!(1).clone(), at!(0).clone());
                    push!(self.call(&next, &it, &[])?);
                }
                Op::NextDone(t) => {
                    let r = pop!();
                    if !matches!(r, Value::Obj(_)) {
                        return Err(self.type_error(&format!("Iterator result {} is not an object", r.text())));
                    }
                    if self.get(&r, key::DONE)?.truthy() {
                        *at!(0) = Value::Undef;
                        f.pc = t as usize;
                    } else {
                        push!(self.get(&r, key::VALUE)?);
                    }
                }
                Op::Take | Op::TakeAll => {
                    let (it, next) = (at!(1).clone(), at!(0).clone());
                    let mut l = Vec::new();
                    loop {
                        match self.iter_next(&it, &next) {
                            Ok(Some(v)) if op == Op::Take => {
                                push!(v);
                                break;
                            }
                            Ok(Some(v)) => l.push(v),
                            Ok(None) => {
                                *at!(0) = Value::Undef;
                                push!(if op == Op::Take { Value::Undef } else { self.array(l) });
                                break;
                            }
                            Err(e) => {
                                *at!(0) = Value::Undef;
                                return Err(e);
                            }
                        }
                    }
                }
                Op::IterClose => {
                    let next = pop!();
                    let it = pop!();
                    self.iter_close(&it, &next)?;
                }
                Op::IterAbort => {
                    let e = pop!();
                    let next = pop!();
                    let it = pop!();
                    let r = self.iter_close(&it, &next);
                    if let (Value::Hole, Err(e)) = (&e, r) {
                        return Err(e);
                    }
                    return Err(e);
                }
                Op::Yield => return Ok(Exit::Yield(pop!())),
                Op::Await => return Ok(Exit::Await(pop!())),
                Op::YieldAll => {
                    let v = pop!();
                    let (it, next) = (at!(1).clone(), at!(0).clone());
                    let (v, done) = match (&it, &next) {
                        (Value::Obj(_), Value::Hole | Value::Undef) => match self.iter_next(&it, &next)? {
                            Some(v) => (v, false),
                            None => (Value::Undef, true),
                        },
                        (Value::Obj(o), Value::Null) => self.resume(o, Input::Send(v))?,
                        _ => {
                            let r = self.call(&next, &it, &[v])?;
                            if !matches!(r, Value::Obj(_)) {
                                return Err(self.type_error(&format!("Iterator result {} is not an object", r.text())));
                            }
                            (self.get(&r, key::VALUE)?, self.get(&r, key::DONE)?.truthy())
                        }
                    };
                    if done {
                        f.v.pop();
                        *at!(0) = v;
                    } else {
                        f.pc -= 1;
                        return Ok(Exit::Yield(v));
                    }
                }
                Op::NeedObject => {
                    if at!(0).is_nullish() {
                        let t = at!(0).text();
                        return Err(self.type_error(&format!("Cannot destructure '{t}' as it is {t}.")));
                    }
                }
                Op::Import => {
                    let v = pop!();
                    let name = self.to_text(&v)?;
                    let from = code.source.as_ref().map(|s| s.name.to_string()).unwrap_or_default();
                    push!(self.import(&name, &from));
                }
                Op::Meta => {
                    let url = code.source.as_ref().map_or("".into(), |s| s.name.clone());
                    push!(self.record([(Key::from("url"), url.into())]));
                }
            }
        }
    }

    /// Names a function after the property that it becomes.
    fn call_it(&mut self, f: &Value, k: Key, before: &str) {
        let Value::Obj(o) = f else { return };
        let mut b = o.borrow_mut();
        let Kind::Func(c) = &b.kind else { return };
        if c.code.name.is_none() && b.props.get(key::NAME).is_none() && b.lazy {
            let n = super::object::name_text(Some(k));
            b.props.push(key::NAME, CHANGE, if before.is_empty() { n } else { format!("{before}{}", n.text()).into() });
        }
    }

    /// Copies what is listed, but for some names.
    pub fn copy(&mut self, to: &ObjRc, from: &Value, but: &[Key]) -> R<()> {
        if from.is_nullish() {
            return Ok(());
        }
        let o = self.to_object(from)?;
        for k in self.own_keys(&o)? {
            if but.contains(&k) {
                continue;
            }
            if let Some((flags, v)) = self.own(&o, k)? {
                if flags & LIST != 0 {
                    let v = if let Value::Pair(_) = v { self.get(from, k)? } else { v };
                    self.define(to, k, OPEN, v)?;
                }
            }
        }
        Ok(())
    }

    #[inline]
    pub fn elem(&mut self, o: &Value, k: &Value) -> R {
        if let (Value::Obj(r), Value::Num(n)) = (o, k) {
            let i = *n as usize;
            if i as f64 == *n {
                match &r.borrow().kind {
                    Kind::Array(a) => match a.get(i) {
                        Some(Value::Hole | Value::Pair(_)) | None => {}
                        Some(v) => return Ok(v.clone()),
                    },
                    Kind::Typed(d, at, len, e) if i < *len => {
                        let d = d.borrow();
                        let from = at + i * e.size();
                        if from + e.size() <= d.len() {
                            return Ok(e.read(&d[from..]));
                        }
                    }
                    _ => {}
                }
            }
        }
        if o.is_nullish() {
            return Err(self.type_error(&format!("Cannot read properties of {} (reading '{}')", o.text(), k.text())));
        }
        let k = self.key(k)?;
        self.get(o, k)
    }

    #[inline]
    fn set_elem(&mut self, o: &Value, k: &Value, v: Value, strict: bool) -> R<()> {
        if let (Value::Obj(r), Value::Num(n)) = (o, k) {
            let i = *n as usize;
            if i as f64 == *n {
                let mut b = r.borrow_mut();
                let b = &mut *b;
                match &mut b.kind {
                    Kind::Array(a) if !b.frozen && !b.closed => {
                        if i == a.len() {
                            a.push(v);
                            return Ok(());
                        }
                        if let Some(x) = a.get_mut(i).filter(|x| !matches!(x, Value::Pair(_))) {
                            *x = v;
                            return Ok(());
                        }
                    }
                    Kind::Typed(d, at, len, e) if i < *len && !matches!(v, Value::Obj(_)) => {
                        let mut d = d.borrow_mut();
                        let from = *at + i * e.size();
                        if from + e.size() <= d.len() {
                            e.write(&mut d[from..], &v);
                            return Ok(());
                        }
                    }
                    _ => {}
                }
            }
        }
        if o.is_nullish() {
            return Err(self.type_error(&format!("Cannot set properties of {} (setting '{}')", o.text(), k.text())));
        }
        let k = self.key(k)?;
        if !self.put(o, k, v)? && strict {
            return Err(self.type_error(&format!("Cannot assign to read only property '{}' of object", k.text())));
        }
        Ok(())
    }

    pub fn binary(&mut self, b: Bin, x: &Value, y: &Value) -> R {
        Ok(match b {
            Bin::Add => return self.add(x, y),
            Bin::Seq => strict_eq(x, y).into(),
            Bin::Sne => (!strict_eq(x, y)).into(),
            Bin::Eq => self.loose_eq(x, y)?.into(),
            Bin::Ne => (!self.loose_eq(x, y)?).into(),
            Bin::Lt | Bin::Gt | Bin::Le | Bin::Ge => self.less(b, x, y)?.into(),
            Bin::InstanceOf => self.instance_of(x, y)?.into(),
            Bin::In => {
                let Value::Obj(o) = y else { return Err(self.type_error(&format!("Cannot use 'in' operator to search for '{}' in {}", x.text(), y.text()))) };
                let k = self.key(x)?;
                self.has(o, k)?.into()
            }
            b => return self.math(b, x, y),
        })
    }

    // -- Those that wait

    /// Tells a frame how to go on. It may have an answer at once.
    fn feed(&mut self, f: &mut Frame, i: Input) -> R<Option<Exit>> {
        let was = std::mem::replace(&mut f.started, true);
        if was && matches!(f.closure.code.ops.get(f.pc), Some(Op::YieldAll)) {
            // What is gone through inside is told first.
            let (name, v) = match i {
                Input::Send(v) => {
                    f.v.push(v);
                    return Ok(None);
                }
                Input::Throw(e) => (key::THROW, e),
                Input::Return(v) => (key::RETURN, v),
            };
            f.pc += 1;
            let it = f.v[f.v.len() - 2].clone();
            let r = match self.get(&it, name) {
                Ok(g) if g.is_nullish() => if name == key::THROW { Err(v) } else { self.leave(f, v) },
                Ok(g) => match self.call(&g, &it, &[v]) {
                    Ok(r) => {
                        let v = self.get(&r, key::VALUE)?;
                        if self.get(&r, key::DONE)?.truthy() {
                            if name == key::RETURN {
                                self.leave(f, v)
                            } else {
                                f.v.pop();
                                f.v.pop();
                                f.v.push(v);
                                Ok(None)
                            }
                        } else {
                            f.pc -= 1;
                            Ok(Some(Exit::Yield(v)))
                        }
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            };
            return match r {
                Err(e) if self.catch(f, &e) => Ok(None),
                r => r,
            };
        }
        match i {
            Input::Send(v) => {
                if was {
                    f.v.push(v);
                }
                Ok(None)
            }
            Input::Throw(e) => if was && self.catch(f, &e) { Ok(None) } else { Err(e) },
            Input::Return(v) => if was { self.leave(f, v) } else { Ok(Some(Exit::Return(v))) },
        }
    }

    fn leave(&mut self, f: &mut Frame, v: Value) -> R<Option<Exit>> {
        f.leaving = Some(v);
        if self.catch(f, &Value::Hole) { Ok(None) } else { Ok(Some(Exit::Return(f.leaving.take().unwrap_or_default()))) }
    }

    fn step(&mut self, f: &mut Frame, i: Input) -> R<Exit> {
        match self.feed(f, i)? {
            Some(x) => Ok(x),
            None => self.run_frame(f),
        }
    }

    /// Lets a generator go on: what it gives, and whether it is done.
    pub fn resume(&mut self, o: &ObjRc, i: Input) -> R<(Value, bool)> {
        self.deep()?;
        let f = match &mut o.borrow_mut().kind {
            Kind::Frame(f) => f.take(),
            _ => return Err(self.type_error("next method called on incompatible receiver")),
        };
        let Some(mut f) = f else {
            return match i {
                Input::Send(_) => Ok((Value::Undef, true)),
                Input::Return(v) => Ok((v, true)),
                Input::Throw(e) => Err(e),
            };
        };
        match self.step(&mut f, i)? {
            Exit::Yield(v) => {
                if let Kind::Frame(x) = &mut o.borrow_mut().kind {
                    *x = Some(f);
                }
                Ok((v, false))
            }
            Exit::Return(v) | Exit::Await(v) => Ok((v, true)),
        }
    }

    /// Runs an asynchronous function until it waits or ends.
    fn drive(&mut self, mut f: Box<Frame>, i: Option<Input>) {
        let r = match i {
            Some(i) => self.step(&mut f, i),
            None => self.run_frame(&mut f),
        };
        let Some(p) = f.promise.clone() else { return };
        match r {
            Ok(Exit::Await(v)) => {
                let o = make(Kind::Frame(Some(f)), "Object", None);
                self.wait(v, o);
            }
            Ok(Exit::Return(v) | Exit::Yield(v)) => self.resolve(&p, v),
            Err(e) => self.reject(&p, e),
        }
    }

    /// Lets something go on when `v` is there.
    fn wait(&mut self, v: Value, o: ObjRc) {
        let p = self.promise_of(v);
        self.then(&p, Then::Go(o));
    }

    /// What waited goes on.
    fn go_on(&mut self, o: ObjRc, i: Input) {
        let stream = if let Kind::Own(s) = &o.borrow().kind { s.clone().downcast::<Stream>().ok() } else { None };
        if let Some(s) = stream {
            let f = s.frame.borrow_mut().take();
            match f {
                Some(f) => self.stream(&o, &s, f, i),
                None => {
                    // The value of a `return` that came before or after all.
                    s.busy.set(false);
                    if let Some((_, p)) = { let x = s.queue.borrow_mut().pop_front(); x } {
                        match i {
                            Input::Throw(e) => self.reject(&p, e),
                            Input::Send(v) | Input::Return(v) => {
                                let r = self.iter_result(v, true);
                                self.resolve(&p, r);
                            }
                        }
                    }
                }
            }
            return self.pump(&o, &s);
        }
        let f = if let Kind::Frame(f) = &mut o.borrow_mut().kind { f.take() } else { None };
        if let Some(f) = f {
            self.drive(f, Some(i));
        }
    }

    /// Asks an asynchronous generator for something.
    pub fn ask_stream(&mut self, o: &Value, i: Input) -> R {
        let p = self.promise();
        let s = o.as_obj().and_then(|o| if let Kind::Own(s) = &o.borrow().kind { s.clone().downcast::<Stream>().ok() } else { None });
        match (s, o) {
            (Some(s), Value::Obj(o)) => {
                s.queue.borrow_mut().push_back((i, p.clone()));
                self.pump(o, &s);
            }
            _ => {
                let e = self.type_error("next method called on incompatible receiver");
                self.reject(&p, e);
            }
        }
        Ok(p.into())
    }

    fn pump(&mut self, o: &ObjRc, s: &Rc<Stream>) {
        while !s.busy.get() {
            let Some(i) = s.queue.borrow_mut().front_mut().map(|x| std::mem::replace(&mut x.0, Input::Send(Value::Undef))) else { return };
            let f = s.frame.borrow_mut().take();
            match (f, i) {
                (Some(f), Input::Return(v)) if !f.started => {
                    s.busy.set(true);
                    self.wait(v, o.clone());
                }
                (Some(f), i) => {
                    s.busy.set(true);
                    self.stream(o, s, f, i);
                }
                (None, Input::Return(v)) => {
                    s.busy.set(true);
                    self.wait(v, o.clone());
                }
                (None, i) => {
                    let Some((_, p)) = s.queue.borrow_mut().pop_front() else { return };
                    match i {
                        Input::Throw(e) => self.reject(&p, e),
                        _ => {
                            let r = self.iter_result(Value::Undef, true);
                            self.resolve(&p, r);
                        }
                    }
                }
            }
        }
    }

    fn stream(&mut self, o: &ObjRc, s: &Rc<Stream>, mut f: Box<Frame>, i: Input) {
        let r = self.step(&mut f, i);
        if let Ok(Exit::Await(v)) = r {
            *s.frame.borrow_mut() = Some(f);
            return self.wait(v, o.clone());
        }
        s.busy.set(false);
        let Some((_, p)) = s.queue.borrow_mut().pop_front() else { return };
        match r {
            Ok(Exit::Yield(v)) => {
                *s.frame.borrow_mut() = Some(f);
                let r = self.iter_result(v, false);
                self.resolve(&p, r);
            }
            Ok(Exit::Return(v) | Exit::Await(v)) => {
                let r = self.iter_result(v, true);
                self.resolve(&p, r);
            }
            Err(e) => self.reject(&p, e),
        }
    }

    // -- Promises

    pub fn promise(&mut self) -> ObjRc {
        make(Kind::Promise(Promise { state: State::Waiting, then: Vec::new(), heard: false }), "Promise", Some(self.p.promise.clone()))
    }

    /// A promise of the value; the value itself when it is one.
    pub fn promise_of(&mut self, v: Value) -> ObjRc {
        if let Value::Obj(o) = &v {
            if matches!(o.borrow().kind, Kind::Promise(_)) {
                return o.clone();
            }
        }
        let p = self.promise();
        self.resolve(&p, v);
        p
    }

    pub fn resolve(&mut self, p: &ObjRc, v: Value) {
        if let Value::Obj(o) = &v {
            if Rc::ptr_eq(o, p) {
                let e = self.type_error("Chaining cycle detected for promise #<Promise>");
                return self.reject(p, e);
            }
            match self.get(&v, key::THEN) {
                Err(e) => return self.reject(p, e),
                Ok(then) if then.is_callable() => return self.jobs.push_back(Job::Follow(v, then, p.clone())),
                Ok(_) => {}
            }
        }
        self.settle(p, Ok(v));
    }

    pub fn reject(&mut self, p: &ObjRc, e: Value) {
        self.settle(p, Err(e));
    }

    fn settle(&mut self, p: &ObjRc, r: Result<Value, Value>) {
        let l = {
            let mut b = p.borrow_mut();
            let Kind::Promise(q) = &mut b.kind else { return };
            if !matches!(q.state, State::Waiting) {
                return;
            }
            q.state = match &r {
                Ok(v) => State::Done(v.clone()),
                Err(e) => State::Failed(e.clone()),
            };
            if r.is_err() && !q.heard {
                self.unheard.push(p.clone());
            }
            std::mem::take(&mut q.then)
        };
        for t in l {
            self.tell(t, r.clone());
        }
    }

    fn tell(&mut self, t: Then, r: Result<Value, Value>) {
        let ok = r.is_ok();
        let v = r.unwrap_or_else(|e| e);
        self.jobs.push_back(match t {
            Then::Call(a, b, next) => Job::Then(if ok { a } else { b }, v, next, ok),
            Then::Go(o) => Job::Go(o, if ok { Input::Send(v) } else { Input::Throw(v) }),
        });
    }

    pub fn then(&mut self, p: &ObjRc, t: Then) {
        let r = {
            let mut b = p.borrow_mut();
            let Kind::Promise(q) = &mut b.kind else { return };
            q.heard = true;
            match &q.state {
                State::Waiting => {
                    q.then.push(t);
                    return;
                }
                State::Done(v) => Ok(v.clone()),
                State::Failed(e) => Err(e.clone()),
            }
        };
        self.tell(t, r);
    }

    /// The two functions that settle a promise; only the first call counts.
    pub fn settlers(&mut self, p: &ObjRc) -> (Value, Value) {
        let done = Rc::new(Cell::new(false));
        let (a, b, d) = (p.clone(), p.clone(), done.clone());
        let yes = self.native("", 1, move |it, _, v| {
            if !d.replace(true) {
                it.resolve(&a, v.first().cloned().unwrap_or_default());
            }
            Ok(Value::Undef)
        });
        let no = self.native("", 1, move |it, _, v| {
            if !done.replace(true) {
                it.reject(&b, v.first().cloned().unwrap_or_default());
            }
            Ok(Value::Undef)
        });
        (yes.into(), no.into())
    }

    /// Failures of promises that nobody listened to, once.
    pub fn take_unheard(&mut self) -> Vec<Value> {
        let l = std::mem::take(&mut self.unheard);
        l.iter().filter_map(|p| if let Kind::Promise(Promise { state: State::Failed(e), heard: false, .. }) = &p.borrow().kind { Some(e.clone()) } else { None }).collect()
    }

    /// Runs the code of a module with its variables.
    pub fn run_module(&mut self, code: Rc<Code>, vars: Vec<Var>) -> ObjRc {
        let c = Rc::new(Closure { code, ups: vars.into(), home: None, fields: Default::default() });
        self.outermost(|it| {
            let mut f = it.enter(&c, Value::Undef, &[], None, &Value::Undef);
            let p = it.promise();
            (f.promise, f.started) = (Some(p.clone()), true);
            it.drive(Box::new(f), None);
            p
        })
    }

    /// A function that was made from texts.
    pub fn function_of(&mut self, params: &str, body: &str, kind: &str) -> R {
        let made = super::parse::function(params, body, kind).and_then(|f| {
            let text = format!("({kind} anonymous({params}\n) {{\n{body}\n}})");
            super::compile::alone(&f, Rc::new(Source { name: "anonymous".into(), text: text.into() }))
        });
        match made {
            Ok(code) => {
                let c = Closure { code, ups: Box::new([]), home: None, fields: Default::default() };
                let o = make(Kind::Func(Rc::new(c)), "Function", Some(self.p.function.clone()));
                o.borrow_mut().lazy = true;
                Ok(o.into())
            }
            Err(w) => Err(self.syntax_error(&w, "anonymous")),
        }
    }
}

/// Gives a property something that reads it or writes it.
fn pair(o: &ObjRc, k: Key, reads: bool, f: Value, flags: u8) {
    let mut b = o.borrow_mut();
    let (mut r, mut w) = match b.props.get(k) {
        Some((_, Value::Pair(p))) => (p.0.clone(), p.1.clone()),
        _ => Default::default(),
    };
    if reads { r = f } else { w = f }
    b.props.put(k, flags, Value::Pair(Rc::new((r, w))));
}
