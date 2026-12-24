//! A JavaScript interpreter for PDF scripts: ES5 plus the commonly used
//! ES2015–ES2020 language (let/const block scoping, arrow functions,
//! classes with fields, getters/setters and `super`, destructuring,
//! default/rest parameters, spread, template literals, for-of, labels,
//! optional chaining, nullish coalescing, generators, async/await with
//! promises and a job queue, Map/Set/Symbol.iterator), regular
//! expressions, `Date` with the local time zone, `JSON`, and a step limit.
//!
//! Generator and async function bodies are lowered (`lower`) so that every
//! `yield`/`await` sits at statement level, and run on a resumable
//! executor (`exec`); everything else is a direct tree walk.

pub mod ast;
pub mod bigint;
mod builtins;
pub mod date;
mod es6;
mod exec;
mod lex;
mod lower;
mod parse;
pub mod regex;
mod stdlib;
pub mod tz;

pub use stdlib::make_date;

use crate::util::deep::{too_deep, Deep};
use ast::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::rc::{Rc, Weak};

// ---------------------------------------------------------------------------
// Values

pub type ObjRc = Rc<RefCell<Obj>>;
pub type NativeFn = Rc<dyn Fn(&mut Interp, Value, Vec<Value>) -> Result<Value, Value>>;

#[derive(Clone)]
pub enum Value {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    BigInt(Rc<bigint::BigInt>),
    Str(Rc<str>),
    Obj(ObjRc),
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_str())
    }
}

/// The function context: `this`, the home object (for `super`),
/// `new.target` and, in class constructors, the class.
#[derive(Clone)]
pub struct Fctx {
    pub this: Value,
    pub home: Option<ObjRc>,
    pub new_target: Value,
    pub class: Option<Rc<ClassInfo>>,
}

pub struct ClassInfo {
    pub parent: Option<Value>,
    /// Instance fields: (name, initializer).
    pub fields: Vec<(Rc<str>, Option<Expr>)>,
    pub scope: Rc<Scope>,
    pub proto: ObjRc,
    /// No explicit constructor: pass the arguments to the parent.
    pub default_ctor: bool,
}

pub struct Closure {
    pub def: Rc<FuncDef>,
    pub scope: Rc<Scope>,
    /// Arrow functions: the enclosing function context.
    pub lexical: Option<Rc<Fctx>>,
    pub home: Option<ObjRc>,
    pub class: Option<Rc<ClassInfo>>,
}

/// A key for Map/Set (SameValueZero).
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum MapKey {
    Undef,
    Null,
    Bool(bool),
    Num(u64),
    Str(Rc<str>),
    BigInt(bigint::BigInt),
    Obj(usize),
}

impl MapKey {
    pub fn of(v: &Value) -> MapKey {
        match v {
            Value::Undef => MapKey::Undef,
            Value::Null => MapKey::Null,
            Value::Bool(b) => MapKey::Bool(*b),
            Value::Num(n) => MapKey::Num(if n.is_nan() { f64::NAN.to_bits() } else if *n == 0.0 { 0 } else { n.to_bits() }),
            Value::Str(s) => MapKey::Str(s.clone()),
            Value::BigInt(b) => MapKey::BigInt(b.as_ref().clone()),
            Value::Obj(o) => MapKey::Obj(Rc::as_ptr(o) as *const u8 as usize),
        }
    }
}

#[derive(Default)]
pub struct MapData {
    pub entries: Vec<Option<(Value, Value)>>,
    pub index: HashMap<MapKey, usize>,
}

impl MapData {
    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.index.get(&MapKey::of(k)).and_then(|&i| self.entries[i].as_ref().map(|e| &e.1))
    }
    pub fn set(&mut self, k: Value, v: Value) {
        match self.index.get(&MapKey::of(&k)) {
            Some(&i) => self.entries[i] = Some((k, v)),
            None => {
                self.index.insert(MapKey::of(&k), self.entries.len());
                self.entries.push(Some((k, v)));
            }
        }
    }
    pub fn delete(&mut self, k: &Value) -> bool {
        match self.index.remove(&MapKey::of(k)) {
            Some(i) => {
                self.entries[i] = None;
                true
            }
            None => false,
        }
    }
    pub fn len(&self) -> usize {
        self.index.len()
    }
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
    }
    pub fn live(&self) -> Vec<(Value, Value)> {
        self.entries.iter().flatten().cloned().collect()
    }
}

#[derive(Clone)]
pub enum PState {
    Pending,
    Fulfilled(Value),
    Rejected(Value),
}

pub struct PromiseData {
    pub state: PState,
    /// (on fulfilled, on rejected, derived promise)
    pub reactions: Vec<(Value, Value, Value)>,
}

pub enum Kind {
    Plain,
    Array(Vec<Value>),
    Func(Rc<Closure>),
    Native(NativeFn),
    /// Host object with property hooks (get, set).
    Host(Rc<dyn Fn(&str) -> Option<Value>>, Rc<dyn Fn(&str, Value) -> bool>),
    RegExp(Rc<regex::Regex>),
    /// Milliseconds since 1970 (NaN = invalid date).
    Date(f64),
    Map(MapData),
    Set(MapData),
    Promise(PromiseData),
    Generator(Rc<RefCell<exec::Generator>>),
    /// Boxed primitive (new Number / String / Boolean).
    Boxed(Value),
}

pub struct Accessor {
    pub name: Rc<str>,
    pub get: Option<Value>,
    pub set: Option<Value>,
}

pub struct Obj {
    pub props: Vec<(Rc<str>, Value)>,
    pub kind: Kind,
    pub class: &'static str,
    /// Prototype (objects made by `new F`, `Object.create`, classes).
    pub proto: Option<ObjRc>,
    pub accessors: Vec<Accessor>,
    /// Object.freeze / preventExtensions.
    pub frozen: bool,
    /// Non-default property attributes ([`NON_ENUM`], [`READ_ONLY`],
    /// [`NON_CONFIG`]); a property not listed has all three defaults.
    pub attrs: Vec<(Rc<str>, u8)>,
}

/// Property attribute: not listed by keys / for-in / JSON.
pub const NON_ENUM: u8 = 1;
/// Property attribute: assignments are ignored.
pub const READ_ONLY: u8 = 2;
/// Property attribute: cannot be deleted or redefined.
pub const NON_CONFIG: u8 = 4;

impl Obj {
    pub fn get_own(&self, k: &str) -> Option<Value> {
        self.props.iter().find(|(n, _)| &**n == k).map(|(_, v)| v.clone())
    }
    /// The attribute bits of an own property.
    pub fn flags(&self, k: &str) -> u8 {
        if self.attrs.is_empty() {
            return 0;
        }
        self.attrs.iter().find(|(n, _)| &**n == k).map(|x| x.1).unwrap_or(0)
    }
    pub fn set_flags(&mut self, k: &str, f: u8) {
        match self.attrs.iter().position(|(n, _)| &**n == k) {
            Some(i) if f == 0 => {
                self.attrs.remove(i);
            }
            Some(i) => self.attrs[i].1 = f,
            None if f != 0 => self.attrs.push((Rc::from(k), f)),
            None => {}
        }
    }
    /// Writes a data property, ignoring freezing and attributes.
    pub fn force_own(&mut self, k: &str, v: Value) {
        match self.props.iter_mut().find(|(n, _)| &**n == k) {
            Some(e) => e.1 = v,
            None => self.props.push((Rc::from(k), v)),
        }
    }
    pub fn set_own(&mut self, k: &str, v: Value) {
        if self.frozen || self.flags(k) & READ_ONLY != 0 {
            return;
        }
        match self.props.iter_mut().find(|(n, _)| &**n == k) {
            Some(e) => e.1 = v,
            None => self.props.push((Rc::from(k), v)),
        }
    }
    fn accessor(&self, k: &str) -> Option<&Accessor> {
        if self.accessors.is_empty() {
            return None;
        }
        self.accessors.iter().find(|a| &*a.name == k)
    }
    pub fn has_own(&self, k: &str) -> bool {
        self.props.iter().any(|(n, _)| &**n == k) || self.accessor(k).is_some() || matches!(&self.kind, Kind::Array(a) if k == "length" || k.parse::<usize>().map(|i| i < a.len()).unwrap_or(false))
    }
}

/// The objects of this thread's interpreters. They refer to each other in
/// circles (a function and its prototype, say), which counting references
/// never frees; so the last interpreter to go empties them all.
struct Made {
    interps: usize,
    objs: Vec<Weak<RefCell<Obj>>>,
    /// How many there are when those that are gone are next left out.
    sweep: usize,
}

thread_local! {
    static MADE: RefCell<Made> = const { RefCell::new(Made { interps: 0, objs: Vec::new(), sweep: 0 }) };
}

/// Says that there is an interpreter.
struct Alive;

impl Alive {
    fn new() -> Alive {
        MADE.with_borrow_mut(|m| m.interps += 1);
        Alive
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        let objs = MADE.with_borrow_mut(|m| {
            m.interps -= 1;
            if m.interps == 0 { std::mem::take(&mut m.objs) } else { Vec::new() }
        });
        // All are emptied before anything in them goes: long chains of
        // objects are no deep recursion then.
        let held: Vec<Obj> = objs.iter().filter_map(Weak::upgrade).map(|o| o.replace(Obj::of("Object", Kind::Plain))).collect();
        drop(held);
    }
}

impl Obj {
    fn of(class: &'static str, kind: Kind) -> Obj {
        Obj { props: Vec::new(), kind, class, proto: None, accessors: Vec::new(), frozen: false, attrs: Vec::new() }
    }
}

fn keep(o: Obj) -> ObjRc {
    let o = Rc::new(RefCell::new(o));
    MADE.with_borrow_mut(|m| {
        if m.interps > 0 {
            if m.objs.len() >= m.sweep {
                m.objs.retain(|w| w.strong_count() > 0);
                m.sweep = (m.objs.len() * 2).max(4096);
            }
            m.objs.push(Rc::downgrade(&o));
        }
    });
    o
}

pub fn new_obj(class: &'static str, kind: Kind) -> Value {
    Value::Obj(keep(Obj::of(class, kind)))
}

pub fn new_array(v: Vec<Value>) -> Value {
    new_obj("Array", Kind::Array(v))
}

pub fn native(f: impl Fn(&mut Interp, Value, Vec<Value>) -> Result<Value, Value> + 'static) -> Value {
    new_obj("Function", Kind::Native(Rc::new(f)))
}

pub fn num_to_str(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else if n == 0.0 {
        "0".into()
    } else if n == n.trunc() && n.abs() < 1e21 {
        // Shortest round-trip digits, padded with zeros (as JavaScript).
        format!("{n}")
    } else if n.abs() >= 1e21 || n.abs() < 1e-6 {
        // Exponent form like JavaScript: 1e+21, 1.5e-7.
        let e = format!("{n:e}");
        match e.split_once('e') {
            Some((m, x)) => {
                let x: i32 = x.parse().unwrap_or(0);
                format!("{m}e{}{}", if x < 0 { "-" } else { "+" }, x.abs())
            }
            None => e,
        }
    } else {
        format!("{n}")
    }
}

/// Symbols are represented as strings with this prefix.
pub const SYM: &str = "\u{0}@@";

/// Private class members (`#x`) are stored under this prefix, so they are
/// hidden from keys, for-in, JSON and reflection.
pub const PRIVATE: &str = "\u{0}#";

pub fn sym(name: &str) -> Value {
    Value::str(&format!("{SYM}{name}"))
}

/// The description of a symbol value (the part after [`SYM`]): `n:desc`
/// for `Symbol(desc)`, `forN:key` for registered ones, `n` for
/// `Symbol()`, otherwise a well-known name.
pub fn symbol_description(body: &str) -> Option<String> {
    match body.split_once(':') {
        Some((_, d)) => Some(d.to_string()),
        None if body.bytes().all(|b| b.is_ascii_digit()) => None,
        None => Some(format!("Symbol.{body}")),
    }
}

impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(Rc::from(s))
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undef | Value::Null)
    }

    pub fn as_obj(&self) -> Option<&ObjRc> {
        match self {
            Value::Obj(o) => Some(o),
            _ => None,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Undef | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::BigInt(b) => !b.is_zero(),
            Value::Str(s) => !s.is_empty(),
            Value::Obj(_) => true,
        }
    }

    pub fn to_num(&self) -> f64 {
        match self {
            Value::Undef => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => *b as i32 as f64,
            Value::Num(n) => *n,
            Value::BigInt(b) => b.to_f64(),
            Value::Str(s) => {
                let t = s.trim();
                let radix_num = |d: &str, r: u32| bigint::BigInt::from_digits(d, r).map(|v| v.to_f64()).unwrap_or(f64::NAN);
                if t.is_empty() {
                    0.0
                } else if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    radix_num(h, 16)
                } else if let Some(b) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
                    radix_num(b, 2)
                } else if let Some(o) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
                    radix_num(o, 8)
                } else if t == "Infinity" || t == "+Infinity" {
                    f64::INFINITY
                } else if t == "-Infinity" {
                    f64::NEG_INFINITY
                } else if t.chars().any(|c| c.is_alphabetic() && c != 'e' && c != 'E') {
                    f64::NAN
                } else {
                    t.parse().unwrap_or(f64::NAN)
                }
            }
            Value::Obj(o) => match &o.borrow().kind {
                Kind::Array(a) if a.len() == 1 => a[0].to_num(),
                Kind::Array(a) if a.is_empty() => 0.0,
                Kind::Date(t) => *t,
                Kind::Boxed(v) => v.to_num(),
                _ => f64::NAN,
            },
        }
    }

    pub fn to_str(&self) -> String {
        match self {
            Value::Undef => "undefined".into(),
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Num(n) => num_to_str(*n),
            Value::BigInt(b) => b.to_string_radix(10),
            Value::Str(s) => match s.strip_prefix(SYM) {
                Some(d) => format!("Symbol({})", symbol_description(d).unwrap_or_default()),
                None => s.to_string(),
            },
            Value::Obj(o) => {
                let o = o.borrow();
                match &o.kind {
                    Kind::Array(a) => a.iter().map(|v| if matches!(v, Value::Undef | Value::Null) { String::new() } else { v.to_str() }).collect::<Vec<_>>().join(","),
                    Kind::Func(c) => format!("function {}() {{ [code] }}", c.def.name.as_deref().unwrap_or("")),
                    Kind::Native(_) => "function () { [native code] }".into(),
                    Kind::RegExp(r) => format!("/{}/{}", r.source, r.flags()),
                    Kind::Date(t) => date::to_string(*t),
                    Kind::Boxed(v) => v.to_str(),
                    _ if o.class == "Error" => {
                        let name = o.get_own("name").map(|v| v.to_str()).or_else(|| o.proto.as_ref().and_then(|p| p.borrow().get_own("name").map(|v| v.to_str()))).unwrap_or_else(|| "Error".into());
                        match o.get_own("message").map(|v| v.to_str()) {
                            Some(m) if !m.is_empty() => format!("{name}: {m}"),
                            _ => name,
                        }
                    }
                    _ => format!("[object {}]", o.class),
                }
            }
        }
    }

    pub fn type_of(&self) -> &'static str {
        match self {
            Value::Undef => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::BigInt(_) => "bigint",
            Value::Str(s) if s.starts_with(SYM) => "symbol",
            Value::Str(_) => "string",
            Value::Obj(o) => match o.borrow().kind {
                Kind::Func(..) | Kind::Native(_) => "function",
                _ => "object",
            },
        }
    }

    pub fn is_callable(&self) -> bool {
        matches!(self, Value::Obj(o) if matches!(o.borrow().kind, Kind::Func(..) | Kind::Native(_)))
    }
}

pub fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undef, Value::Undef) | (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Obj(x), Value::Obj(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

/// SameValueZero (includes, Map/Set).
/// SameValue (Object.is): like === but NaN equals NaN and +0 differs from -0.
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(p), Value::Num(q)) => (p.is_nan() && q.is_nan()) || (p == q && p.is_sign_negative() == q.is_sign_negative()),
        _ => strict_eq(a, b),
    }
}

pub fn same_value_zero(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) if x.is_nan() && y.is_nan() => true,
        _ => strict_eq(a, b),
    }
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undef | Value::Null, Value::Undef | Value::Null) => true,
        (Value::Undef | Value::Null, _) | (_, Value::Undef | Value::Null) => false,
        (Value::Obj(_), Value::Obj(_)) => strict_eq(a, b),
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        (Value::BigInt(x), Value::Num(n)) | (Value::Num(n), Value::BigInt(x)) => x.cmp_f64(*n) == Some(std::cmp::Ordering::Equal),
        (Value::BigInt(x), Value::Str(s)) | (Value::Str(s), Value::BigInt(x)) => bigint::BigInt::parse(s).is_some_and(|y| **x == y),
        (Value::BigInt(x), Value::Bool(v)) | (Value::Bool(v), Value::BigInt(x)) => **x == bigint::BigInt::from_i64(*v as i64),
        (Value::Obj(_), _) => loose_eq(&Value::str(&a.to_str()), b),
        (_, Value::Obj(_)) => loose_eq(a, &Value::str(&b.to_str())),
        _ => a.to_num() == b.to_num(),
    }
}

// ---------------------------------------------------------------------------
// Scopes

pub struct Scope {
    vars: RefCell<HashMap<Rc<str>, Value>>,
    consts: RefCell<Vec<Rc<str>>>,
    parent: Option<Rc<Scope>>,
    /// Function (or global) scope: `var` declarations land here.
    func: bool,
}

impl Scope {
    fn new(parent: Option<Rc<Scope>>) -> Rc<Scope> {
        Rc::new(Scope { vars: RefCell::new(HashMap::new()), consts: RefCell::new(Vec::new()), parent, func: false })
    }
    fn new_func(parent: Option<Rc<Scope>>) -> Rc<Scope> {
        Rc::new(Scope { vars: RefCell::new(HashMap::new()), consts: RefCell::new(Vec::new()), parent, func: true })
    }
    fn lookup(&self, k: &str) -> Option<Value> {
        let mut s = self;
        loop {
            if let Some(v) = s.vars.borrow().get(k) {
                return Some(v.clone());
            }
            s = s.parent.as_deref()?;
        }
    }
    /// Assigns an existing binding; Err for constants, Ok(false) if absent.
    fn assign(&self, k: &str, v: Value) -> Result<bool, ()> {
        let mut s = self;
        loop {
            if let Some(slot) = s.vars.borrow_mut().get_mut(k) {
                if !s.consts.borrow().is_empty() && s.consts.borrow().iter().any(|c| &**c == k) {
                    return Err(());
                }
                *slot = v;
                return Ok(true);
            }
            match s.parent.as_deref() {
                Some(p) => s = p,
                None => return Ok(false),
            }
        }
    }
    pub fn declare(&self, k: &str, v: Value) {
        self.vars.borrow_mut().insert(Rc::from(k), v);
    }
    fn declare_const(&self, k: &str, v: Value) {
        self.vars.borrow_mut().insert(Rc::from(k), v);
        self.consts.borrow_mut().push(Rc::from(k));
    }
    /// The nearest function scope.
    fn func_scope(self: &Rc<Scope>) -> Rc<Scope> {
        let mut s = self.clone();
        while !s.func {
            match &s.parent {
                Some(p) => s = p.clone(),
                None => break,
            }
        }
        s
    }
}

pub enum Flow {
    Normal,
    Return(Value),
    Break(Option<Rc<str>>),
    Continue(Option<Rc<str>>),
}

struct Timer {
    at: f64,
    seq: u64,
    id: u64,
    f: Value,
    args: Vec<Value>,
    interval: Option<f64>,
}

pub struct Interp {
    pub global: Rc<Scope>,
    steps: u64,
    /// After so many a script is ended.
    pub most_steps: u64,
    /// Output of console.println / app.alert.
    pub output: Vec<String>,
    string_proto: ObjRc,
    array_proto: ObjRc,
    number_proto: ObjRc,
    bigint_proto: ObjRc,
    boolean_proto: ObjRc,
    regexp_proto: ObjRc,
    date_proto: ObjRc,
    function_proto: ObjRc,
    object_proto: ObjRc,
    error_proto: ObjRc,
    map_proto: ObjRc,
    set_proto: ObjRc,
    promise_proto: ObjRc,
    generator_proto: ObjRc,
    async_generator_proto: ObjRc,
    depth: u32,
    jobs: VecDeque<(Value, Vec<Value>)>,
    timers: Vec<Timer>,
    timer_seq: u64,
    /// Virtual time for timers (ms).
    pub clock: f64,
    /// Tagged template strings arrays by call site (keyed by the site's
    /// first raw string, which the entry keeps alive).
    template_cache: HashMap<usize, (Rc<str>, Value)>,
    /// The last field: what the others hold is let go before.
    _alive: Alive,
}

const MAX_STEPS: u64 = 5_000_000;

pub fn throw_str<T>(s: &str) -> Result<T, Value> {
    Err(Value::str(s))
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

fn mk_proto() -> ObjRc {
    keep(Obj::of("Object", Kind::Plain))
}

#[derive(Clone, Copy)]
enum Bind {
    Decl(VarKind),
    Assign,
}

impl Interp {
    pub fn new() -> Interp {
        let alive = Alive::new();
        let mut it = Interp {
            global: Scope::new_func(None),
            steps: 0,
            most_steps: MAX_STEPS,
            output: Vec::new(),
            string_proto: mk_proto(),
            array_proto: mk_proto(),
            number_proto: mk_proto(),
            bigint_proto: mk_proto(),
            boolean_proto: mk_proto(),
            regexp_proto: mk_proto(),
            date_proto: mk_proto(),
            function_proto: mk_proto(),
            object_proto: mk_proto(),
            error_proto: mk_proto(),
            map_proto: mk_proto(),
            set_proto: mk_proto(),
            promise_proto: mk_proto(),
            generator_proto: mk_proto(),
            async_generator_proto: mk_proto(),
            depth: 0,
            jobs: VecDeque::new(),
            timers: Vec::new(),
            timer_seq: 0,
            clock: 0.0,
            template_cache: HashMap::new(),
            _alive: alive,
        };
        it.install_builtins();
        it.install_es6();
        it.hide_builtin_props();
        it
    }

    pub fn set_global(&self, k: &str, v: Value) {
        self.global.declare(k, v);
    }

    /// A global variable's value (undefined if absent).
    pub fn global_get(&self, k: &str) -> Value {
        self.global.lookup(k).unwrap_or(Value::Undef)
    }

    /// Runs a script; returns the last expression value or the error text.
    /// Pending promise jobs and timers run afterwards.
    pub fn eval(&mut self, src: &str, this: Value) -> Result<Value, String> {
        let _deep = Deep::begin();
        let prog = parse::parse_program(src)?;
        self.steps = 0;
        let scope = self.global.clone();
        let f = Rc::new(Fctx { this, home: None, new_target: Value::Undef, class: None });
        self.hoist(&prog, &scope, true);
        let mut last = Value::Undef;
        for s in &prog {
            if let Stmt::Expr(e) = s {
                match self.expr(e, &scope, &f) {
                    Ok(v) => last = v,
                    Err(v) => return Err(format!("uncaught exception: {}", v.to_str())),
                }
                continue;
            }
            match self.stmt(s, &scope, &f, None) {
                Ok(Flow::Return(v)) => return Ok(v),
                Ok(_) => {}
                Err(v) => return Err(format!("uncaught exception: {}", v.to_str())),
            }
        }
        if let Err(v) = self.run_jobs() {
            return Err(format!("uncaught exception: {}", v.to_str()));
        }
        Ok(last)
    }

    /// An error when calls and what is in them leave no room on the stack.
    fn room(&mut self) -> Result<(), Value> {
        if too_deep() { Err(self.make_error("RangeError", "maximum call stack size exceeded")) } else { Ok(()) }
    }

    /// Hoists function declarations and (with `var_names`) `var` names.
    fn hoist(&mut self, body: &[Stmt], scope: &Rc<Scope>, var_names: bool) {
        for s in body {
            match s {
                Stmt::Func(f) => {
                    if let Some(n) = &f.name {
                        let v = self.make_function(f, scope, None, None);
                        scope.declare(n, v);
                    }
                }
                _ if var_names => hoist_vars(s, scope),
                _ => {}
            }
        }
    }

    fn tick(&mut self) -> Result<(), Value> {
        self.steps += 1;
        if self.steps > self.most_steps {
            return Err(self.make_error("RangeError", "script step limit exceeded"));
        }
        Ok(())
    }

    /// Creates a function object for a definition.
    pub(crate) fn make_function(&mut self, def: &Rc<FuncDef>, scope: &Rc<Scope>, lexical: Option<Rc<Fctx>>, home: Option<ObjRc>) -> Value {
        let c = Closure { def: def.clone(), scope: scope.clone(), lexical: if def.kind.is_arrow() { lexical } else { None }, home, class: None };
        let f = new_obj("Function", Kind::Func(Rc::new(c)));
        if let Value::Obj(o) = &f {
            let n = def.name.as_deref().unwrap_or("");
            let mut b = o.borrow_mut();
            b.props.push((Rc::from("name"), Value::str(n)));
            b.props.push((Rc::from("length"), Value::Num(def.params.iter().take_while(|p| !p.rest && p.default.is_none()).count() as f64)));
        }
        f
    }

    // -----------------------------------------------------------------
    // Statements

    fn stmts(&mut self, body: &[Stmt], scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<Flow, Value> {
        for s in body {
            match self.stmt(s, scope, f, None)? {
                Flow::Normal => {}
                fl => return Ok(fl),
            }
        }
        Ok(Flow::Normal)
    }

    /// A block's scope: a child scope only when it declares something.
    fn block_scope(&mut self, body: &[Stmt], scope: &Rc<Scope>) -> Rc<Scope> {
        let needs = body.iter().any(|s| matches!(s, Stmt::Var(VarKind::Let | VarKind::Const, _) | Stmt::Class(_) | Stmt::Func(_)));
        if !needs {
            return scope.clone();
        }
        let s = Scope::new(Some(scope.clone()));
        self.hoist(body, &s, false);
        s
    }

    /// Does the loop with `label` handle this break (true) or continue (false)?
    fn loop_flow(fl: &Flow, label: Option<&Rc<str>>) -> Option<bool> {
        match fl {
            Flow::Break(None) => Some(true),
            Flow::Continue(None) => Some(false),
            Flow::Break(Some(l)) if label == Some(l) => Some(true),
            Flow::Continue(Some(l)) if label == Some(l) => Some(false),
            _ => None,
        }
    }

    pub(crate) fn stmt(&mut self, s: &Stmt, scope: &Rc<Scope>, f: &Rc<Fctx>, label: Option<&Rc<str>>) -> Result<Flow, Value> {
        self.tick()?;
        self.room()?;
        match s {
            Stmt::Empty | Stmt::Func(_) => Ok(Flow::Normal),
            Stmt::Class(c) => {
                let v = self.make_class(c, scope, f)?;
                if let Some(n) = &c.name {
                    scope.declare(n, v);
                }
                Ok(Flow::Normal)
            }
            Stmt::Var(kind, decls) => {
                for (pat, init) in decls {
                    let v = match init {
                        Some(e) => {
                            let v = self.expr(e, scope, f)?;
                            self.name_anonymous(&v, pat);
                            v
                        }
                        None => {
                            if *kind == VarKind::Var {
                                continue; // hoisted already
                            }
                            Value::Undef
                        }
                    };
                    self.bind(pat, v, scope, f, Bind::Decl(*kind))?;
                }
                Ok(Flow::Normal)
            }
            Stmt::Expr(e) => {
                self.expr(e, scope, f)?;
                Ok(Flow::Normal)
            }
            Stmt::If(c, t, e) => {
                if self.expr(c, scope, f)?.truthy() {
                    self.stmt(t, scope, f, None)
                } else if let Some(e) = e {
                    self.stmt(e, scope, f, None)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::Block(b) => {
                let sc = self.block_scope(b, scope);
                self.stmts(b, &sc, f)
            }
            Stmt::Labeled(l, inner) => match self.stmt(inner, scope, f, Some(l))? {
                Flow::Break(Some(x)) if &x == l => Ok(Flow::Normal),
                r => Ok(r),
            },
            Stmt::While(c, body) => {
                while self.expr(c, scope, f)?.truthy() {
                    let r = self.stmt(body, scope, f, None)?;
                    match Self::loop_flow(&r, label) {
                        Some(true) => break,
                        Some(false) => continue,
                        None if !matches!(r, Flow::Normal) => return Ok(r),
                        None => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::DoWhile(body, c) => {
                loop {
                    let r = self.stmt(body, scope, f, None)?;
                    match Self::loop_flow(&r, label) {
                        Some(true) => break,
                        Some(false) => {}
                        None if !matches!(r, Flow::Normal) => return Ok(r),
                        None => {}
                    }
                    if !self.expr(c, scope, f)?.truthy() {
                        break;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::For(init, test, upd, body) => {
                // let/const loop variables get a fresh binding per iteration.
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
                let mut sc = if per_iter.is_empty() { scope.clone() } else { Scope::new(Some(scope.clone())) };
                if let Some(i) = init {
                    self.stmt(i, &sc, f, None)?;
                }
                loop {
                    if let Some(t) = test {
                        if !self.expr(t, &sc, f)?.truthy() {
                            break;
                        }
                    }
                    let r = self.stmt(body, &sc, f, None)?;
                    match Self::loop_flow(&r, label) {
                        Some(true) => break,
                        Some(false) => {}
                        None if !matches!(r, Flow::Normal) => return Ok(r),
                        None => {}
                    }
                    if !per_iter.is_empty() {
                        let next = Scope::new(Some(scope.clone()));
                        for n in &per_iter {
                            next.declare(n, sc.lookup(n).unwrap_or(Value::Undef));
                        }
                        sc = next;
                    }
                    if let Some(u) = upd {
                        self.expr(u, &sc, f)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::ForIn(head, obj, body) => {
                let o = self.expr(obj, scope, f)?;
                let keys = self.for_in_keys(&o);
                for k in keys {
                    let sc = self.for_head(head, Value::str(&k), scope, f)?;
                    let r = self.stmt(body, &sc, f, None)?;
                    match Self::loop_flow(&r, label) {
                        Some(true) => break,
                        Some(false) => {}
                        None if !matches!(r, Flow::Normal) => return Ok(r),
                        None => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::ForOf(head, obj, body) => {
                let o = self.expr(obj, scope, f)?;
                let mut it = self.iterate(&o)?;
                loop {
                    let Some(v) = self.iter_next(&mut it)? else { break };
                    let r = self.for_head(head, v, scope, f).and_then(|sc| self.stmt(body, &sc, f, None));
                    let r = match r {
                        Ok(r) => r,
                        Err(e) => {
                            self.iter_close(&it);
                            return Err(e);
                        }
                    };
                    match Self::loop_flow(&r, label) {
                        Some(true) => {
                            self.iter_close(&it);
                            break;
                        }
                        Some(false) => {}
                        None if !matches!(r, Flow::Normal) => {
                            self.iter_close(&it);
                            return Ok(r);
                        }
                        None => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Return(e) => Ok(Flow::Return(match e {
                Some(e) => self.expr(e, scope, f)?,
                None => Value::Undef,
            })),
            Stmt::Break(l) => Ok(Flow::Break(l.clone())),
            Stmt::Continue(l) => Ok(Flow::Continue(l.clone())),
            Stmt::Throw(e) => Err(self.expr(e, scope, f)?),
            Stmt::Try(b, catch, fin) => {
                let bs = self.block_scope(b, scope);
                let r = self.stmts(b, &bs, f);
                let r = match (r, catch) {
                    (Err(exc), Some((param, cb))) => {
                        let cs = Scope::new(Some(scope.clone()));
                        let r = match param {
                            Some(p) => self.bind(p, exc, &cs, f, Bind::Decl(VarKind::Let)),
                            None => Ok(()),
                        };
                        match r {
                            Ok(()) => {
                                self.hoist(cb, &cs, false);
                                self.stmts(cb, &cs, f)
                            }
                            Err(e) => Err(e),
                        }
                    }
                    (r, _) => r,
                };
                if let Some(fb) = fin {
                    let fs = self.block_scope(fb, scope);
                    match self.stmts(fb, &fs, f)? {
                        Flow::Normal => {}
                        flow => return Ok(flow),
                    }
                }
                r
            }
            Stmt::Switch(d, cases) => {
                let v = self.expr(d, scope, f)?;
                let sc = Scope::new(Some(scope.clone()));
                for (_, body) in cases.iter() {
                    self.hoist(body, &sc, false);
                }
                let mut matched = None;
                for (i, (t, _)) in cases.iter().enumerate() {
                    if let Some(t) = t {
                        if strict_eq(&v, &self.expr(t, &sc, f)?) {
                            matched = Some(i);
                            break;
                        }
                    }
                }
                let start = matched.or_else(|| cases.iter().position(|(t, _)| t.is_none()));
                if let Some(s) = start {
                    for (_, body) in &cases[s..] {
                        match self.stmts(body, &sc, f)? {
                            Flow::Break(None) => return Ok(Flow::Normal),
                            Flow::Normal => {}
                            fl => return Ok(fl),
                        }
                    }
                }
                Ok(Flow::Normal)
            }
        }
    }

    /// Binds a for-in/of head for one iteration; returns the body scope.
    fn for_head(&mut self, head: &ForHead, v: Value, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<Rc<Scope>, Value> {
        match head {
            ForHead::Decl(VarKind::Var, p) => {
                self.bind(p, v, scope, f, Bind::Decl(VarKind::Var))?;
                Ok(scope.clone())
            }
            ForHead::Decl(k, p) => {
                let sc = Scope::new(Some(scope.clone()));
                self.bind(p, v, &sc, f, Bind::Decl(*k))?;
                Ok(sc)
            }
            ForHead::Target(p) => {
                self.bind(p, v, scope, f, Bind::Assign)?;
                Ok(scope.clone())
            }
        }
    }

    fn for_in_keys(&mut self, o: &Value) -> Vec<String> {
        let mut keys: Vec<String> = Vec::new();
        let start = match o {
            Value::Obj(o) => o.clone(),
            Value::Str(s) => return (0..s.chars().count()).map(|i| i.to_string()).collect(),
            _ => return keys,
        };
        let mut cur = Some(start.clone());
        let mut guard = 0;
        while let Some(ob) = cur {
            guard += 1;
            if guard > 64 || Rc::ptr_eq(&ob, &self.object_proto) {
                break;
            }
            for k in self.own_keys(&Value::Obj(ob.clone())) {
                if keys.contains(&k) {
                    continue;
                }
                keys.push(k);
            }
            cur = ob.borrow().proto.clone();
        }
        keys
    }

    // -----------------------------------------------------------------
    // Bindings and patterns

    fn bind(&mut self, pat: &Pattern, v: Value, scope: &Rc<Scope>, f: &Rc<Fctx>, how: Bind) -> Result<(), Value> {
        match pat {
            Pattern::Ident(n) => match how {
                Bind::Decl(VarKind::Var) => {
                    // The hoisted binding (function level, or shadowed in between).
                    match scope.assign(n, v.clone()) {
                        Ok(true) => Ok(()),
                        _ => {
                            scope.func_scope().declare(n, v);
                            Ok(())
                        }
                    }
                }
                Bind::Decl(VarKind::Let) => {
                    scope.declare(n, v);
                    Ok(())
                }
                Bind::Decl(VarKind::Const) => {
                    scope.declare_const(n, v);
                    Ok(())
                }
                Bind::Assign => self.assign_ident(n, v, scope),
            },
            Pattern::Target(e) => self.assign_to(e, v, scope, f),
            Pattern::Array(els, rest) => {
                if v.is_nullish() {
                    return Err(self.type_error(&format!("{} is not iterable", v.to_str())));
                }
                let mut it = self.iterate(&v)?;
                for el in els {
                    let item = self.iter_next(&mut it)?;
                    if let Some((p, d)) = el {
                        let mut val = item.unwrap_or(Value::Undef);
                        if matches!(val, Value::Undef) {
                            if let Some(d) = d {
                                val = self.expr(d, scope, f)?;
                                self.name_anonymous(&val, p);
                            }
                        }
                        self.bind(p, val, scope, f, how)?;
                    }
                }
                if let Some(r) = rest {
                    let mut items = Vec::new();
                    while let Some(x) = self.iter_next(&mut it)? {
                        items.push(x);
                    }
                    self.bind(r, new_array(items), scope, f, how)?;
                } else {
                    self.iter_close(&it);
                }
                Ok(())
            }
            Pattern::Object(props, rest) => {
                if v.is_nullish() {
                    return Err(self.type_error(&format!("cannot destructure '{}'", v.to_str())));
                }
                let mut used = Vec::new();
                for (k, p, d) in props {
                    let key = self.prop_key(k, scope, f)?;
                    let mut val = self.get_r(&v, &key)?;
                    used.push(key);
                    if matches!(val, Value::Undef) {
                        if let Some(d) = d {
                            val = self.expr(d, scope, f)?;
                            self.name_anonymous(&val, p);
                        }
                    }
                    self.bind(p, val, scope, f, how)?;
                }
                if let Some(r) = rest {
                    let o = new_obj("Object", Kind::Plain);
                    for k in self.own_keys(&v) {
                        if !used.contains(&k) {
                            let x = self.get_r(&v, &k)?;
                            self.put(&o, &k, x);
                        }
                    }
                    self.bind(r, o, scope, f, how)?;
                }
                Ok(())
            }
        }
    }

    /// Function names for anonymous function/class values (`let f = () => …`).
    fn name_anonymous(&mut self, v: &Value, pat: &Pattern) {
        if let (Value::Obj(o), Pattern::Ident(n)) = (v, pat) {
            let mut b = o.borrow_mut();
            if matches!(b.kind, Kind::Func(_)) {
                if let Some(e) = b.props.iter_mut().find(|(k, _)| &**k == "name") {
                    if e.1.to_str().is_empty() {
                        e.1 = Value::Str(n.clone());
                    }
                }
            }
        }
    }

    fn assign_ident(&mut self, n: &Rc<str>, v: Value, scope: &Rc<Scope>) -> Result<(), Value> {
        match scope.assign(n, v.clone()) {
            Ok(true) => Ok(()),
            Ok(false) => {
                self.global.declare(n, v);
                Ok(())
            }
            Err(()) => Err(self.type_error(&format!("assignment to constant variable '{n}'"))),
        }
    }

    fn assign_to(&mut self, target: &Expr, v: Value, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<(), Value> {
        match target {
            Expr::Ident(n) => self.assign_ident(n, v, scope),
            Expr::Member(o, k, _) => {
                let ov = self.expr(o, scope, f)?;
                let kv = self.expr(k, scope, f)?;
                let key = self.to_key(&kv);
                if ov.is_nullish() {
                    return Err(self.type_error(&format!("cannot set properties of {} (setting '{key}')", ov.to_str())));
                }
                self.put_r(&ov, &key, v)
            }
            Expr::SuperMember(k) => {
                let kv = self.expr(k, scope, f)?;
                let key = self.to_key(&kv);
                let this = f.this.clone();
                self.put_r(&this, &key, v)
            }
            Expr::AssignPattern(p, _) => self.bind(p, v, scope, f, Bind::Assign),
            _ => Err(self.make_error("SyntaxError", "invalid assignment target")),
        }
    }

    pub(crate) fn type_error(&mut self, msg: &str) -> Value {
        self.make_error("TypeError", msg)
    }

    pub(crate) fn make_error(&mut self, name: &str, msg: &str) -> Value {
        let e = new_obj("Error", Kind::Plain);
        if let Value::Obj(o) = &e {
            if let Value::Obj(c) = self.global_get(name) {
                if let Some(Value::Obj(p)) = c.borrow().get_own("prototype") {
                    o.borrow_mut().proto = Some(p);
                }
            }
            let mut b = o.borrow_mut();
            b.props.push((Rc::from("message"), Value::str(msg)));
            b.props.push((Rc::from("name"), Value::str(name)));
            b.set_flags("message", NON_ENUM);
            b.set_flags("name", NON_ENUM);
        }
        e
    }

    // -----------------------------------------------------------------
    // Properties

    /// The property key for a value (symbols keep their tagged string).
    pub fn to_key(&self, v: &Value) -> String {
        match v {
            Value::Num(n) => num_to_str(*n),
            Value::Str(s) => s.to_string(),
            v => v.to_str(),
        }
    }

    fn prop_key(&mut self, k: &PropKey, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<String, Value> {
        Ok(match k {
            PropKey::Static(s) => s.to_string(),
            PropKey::Computed(e) => {
                let v = self.expr(e, scope, f)?;
                let v = self.to_prim_hint(&v, "string")?;
                self.to_key(&v)
            }
        })
    }

    fn class_proto(&self, o: &Obj) -> Option<ObjRc> {
        Some(match &o.kind {
            Kind::Array(_) => self.array_proto.clone(),
            Kind::RegExp(_) => self.regexp_proto.clone(),
            Kind::Date(_) => self.date_proto.clone(),
            Kind::Func(..) | Kind::Native(_) => self.function_proto.clone(),
            Kind::Map(_) => self.map_proto.clone(),
            Kind::Set(_) => self.set_proto.clone(),
            Kind::Promise(_) => self.promise_proto.clone(),
            Kind::Generator(g) => {
                if g.borrow().is_async {
                    self.async_generator_proto.clone()
                } else {
                    self.generator_proto.clone()
                }
            }
            Kind::Boxed(Value::Str(_)) => self.string_proto.clone(),
            Kind::Boxed(Value::Num(_)) => self.number_proto.clone(),
            Kind::Boxed(Value::Bool(_)) => self.boolean_proto.clone(),
            _ if o.class == "Error" => self.error_proto.clone(),
            _ => return None,
        })
    }

    /// The prototype an object effectively has.
    pub fn proto_of(&self, o: &ObjRc) -> Option<ObjRc> {
        let b = o.borrow();
        if let Some(p) = &b.proto {
            return Some(p.clone());
        }
        if Rc::ptr_eq(o, &self.object_proto) || b.class == "NullProto" {
            return None;
        }
        let cp = self.class_proto(&b);
        match cp {
            Some(p) if Rc::ptr_eq(&p, o) => Some(self.object_proto.clone()),
            Some(p) => Some(p),
            None => {
                // The built-in prototypes themselves end at Object.prototype.
                Some(self.object_proto.clone())
            }
        }
    }

    /// Property lookup; getter errors become undefined.
    pub fn get(&mut self, o: &Value, key: &str) -> Value {
        self.get_r(o, key).unwrap_or(Value::Undef)
    }

    pub fn get_r(&mut self, o: &Value, key: &str) -> Result<Value, Value> {
        match o {
            Value::Str(s) => {
                if let Some(body) = s.strip_prefix(SYM) {
                    // Symbol.prototype
                    let desc = symbol_description(body);
                    return Ok(match key {
                        "description" => desc.map(|d| Value::str(&d)).unwrap_or(Value::Undef),
                        "toString" => native(|_, t, _| Ok(Value::str(&t.to_str()))),
                        "valueOf" => native(|_, t, _| Ok(t)),
                        k if k == format!("{SYM}toPrimitive") => native(|_, t, _| Ok(t)),
                        _ => {
                            let p = self.object_proto.clone();
                            return self.lookup_chain(Some(p), key, o);
                        }
                    });
                }
                if key == "length" {
                    return Ok(Value::Num(s.chars().count() as f64));
                }
                if let Ok(i) = key.parse::<usize>() {
                    return Ok(s.chars().nth(i).map(|c| Value::str(&c.to_string())).unwrap_or(Value::Undef));
                }
                let p = self.string_proto.clone();
                self.lookup_chain(Some(p), key, o)
            }
            Value::Num(_) => {
                let p = self.number_proto.clone();
                self.lookup_chain(Some(p), key, o)
            }
            Value::BigInt(_) => {
                let p = self.bigint_proto.clone();
                self.lookup_chain(Some(p), key, o)
            }
            Value::Bool(_) => {
                let p = self.boolean_proto.clone();
                self.lookup_chain(Some(p), key, o)
            }
            Value::Obj(ob) => {
                {
                    let b = ob.borrow();
                    match &b.kind {
                        Kind::Array(a) => {
                            if key == "length" {
                                return Ok(Value::Num(a.len() as f64));
                            }
                            if let Ok(i) = key.parse::<usize>() {
                                if i < a.len() {
                                    return Ok(a[i].clone());
                                }
                            }
                        }
                        Kind::Host(getter, _) => {
                            if let Some(v) = getter(key) {
                                return Ok(v);
                            }
                        }
                        Kind::Boxed(Value::Str(s)) if key == "length" => return Ok(Value::Num(s.chars().count() as f64)),
                        _ => {}
                    }
                }
                let r = self.lookup_chain(Some(ob.clone()), key, o)?;
                if matches!(r, Value::Undef) && key.starts_with(PRIVATE) && !self.has_property(ob, key) {
                    return Err(self.type_error(&format!("cannot read private member #{} from an object whose class did not declare it", &key[PRIVATE.len()..])));
                }
                if matches!(r, Value::Undef) && key == "prototype" {
                    let is_func = matches!(&ob.borrow().kind, Kind::Func(c) if !c.def.kind.is_arrow() && c.def.kind != FnKind::Method && !c.def.kind.is_async());
                    if is_func && !ob.borrow().has_own("prototype") {
                        // Created on first use.
                        let proto = new_obj("Object", Kind::Plain);
                        if let Value::Obj(p) = &proto {
                            p.borrow_mut().props.push((Rc::from("\u{0}constructor"), o.clone()));
                            p.borrow_mut().set_own("constructor", o.clone());
                            p.borrow_mut().set_flags("constructor", NON_ENUM);
                        }
                        ob.borrow_mut().set_own("prototype", proto.clone());
                        ob.borrow_mut().set_flags("prototype", NON_ENUM | NON_CONFIG);
                        return Ok(proto);
                    }
                }
                Ok(r)
            }
            _ => Ok(Value::Undef),
        }
    }

    fn lookup_chain(&mut self, start: Option<ObjRc>, key: &str, receiver: &Value) -> Result<Value, Value> {
        let mut cur = start;
        let mut guard = 0;
        while let Some(ob) = cur {
            guard += 1;
            if guard > 256 {
                break;
            }
            let getter = {
                let b = ob.borrow();
                if let Some(a) = b.accessor(key) {
                    Some(a.get.clone())
                } else {
                    if let Some(v) = b.get_own(key) {
                        return Ok(v);
                    }
                    None
                }
            };
            if let Some(g) = getter {
                return match g {
                    Some(g) => self.call(&g, receiver.clone(), vec![]),
                    None => Ok(Value::Undef),
                };
            }
            cur = self.proto_of(&ob);
        }
        Ok(Value::Undef)
    }

    pub fn put(&mut self, o: &Value, key: &str, v: Value) {
        let _ = self.put_r(o, key, v);
    }

    pub fn put_r(&mut self, o: &Value, key: &str, v: Value) -> Result<(), Value> {
        let Value::Obj(ob) = o else { return Ok(()) };
        {
            let mut b = ob.borrow_mut();
            if b.frozen {
                return Ok(());
            }
            match &mut b.kind {
                Kind::Array(a) => {
                    if let Ok(i) = key.parse::<usize>() {
                        if i < 1 << 24 {
                            if i >= a.len() {
                                a.resize(i + 1, Value::Undef);
                            }
                            a[i] = v;
                        }
                        return Ok(());
                    }
                    if key == "length" {
                        let n = v.to_num().max(0.0) as usize;
                        a.resize(n.min(1 << 24), Value::Undef);
                        return Ok(());
                    }
                }
                Kind::Host(_, setter) => {
                    let setter = setter.clone();
                    drop(b);
                    if setter(key, v.clone()) {
                        return Ok(());
                    }
                    ob.borrow_mut().set_own(key, v);
                    return Ok(());
                }
                _ => {}
            }
            if b.props.iter().any(|(n, _)| &**n == key) {
                b.set_own(key, v);
                return Ok(());
            }
        }
        // Setters on the object or its prototypes; an inherited read-only
        // data property also blocks the assignment.
        let mut cur = Some(ob.clone());
        let mut guard = 0;
        while let Some(p) = cur {
            guard += 1;
            if guard > 256 {
                break;
            }
            let setter = p.borrow().accessor(key).map(|a| a.set.clone());
            if let Some(s) = setter {
                return match s {
                    Some(s) => self.call(&s, o.clone(), vec![v]).map(|_| ()),
                    None => Ok(()),
                };
            }
            if !Rc::ptr_eq(&p, ob) && p.borrow().get_own(key).is_some() {
                if p.borrow().flags(key) & READ_ONLY != 0 {
                    return Ok(());
                }
                break;
            }
            cur = self.proto_of(&p);
        }
        ob.borrow_mut().set_own(key, v);
        Ok(())
    }

    /// Whether `target` is on the prototype chain starting at `start`.
    pub fn proto_chain_has(&self, start: &ObjRc, target: &ObjRc) -> bool {
        let mut cur = Some(start.clone());
        let mut guard = 0;
        while let Some(p) = cur {
            guard += 1;
            if guard > 256 {
                break;
            }
            if Rc::ptr_eq(&p, target) {
                return true;
            }
            cur = self.proto_of(&p);
        }
        false
    }

    /// HasProperty: an own or inherited property.
    pub fn has_property(&self, o: &ObjRc, k: &str) -> bool {
        let mut cur = Some(o.clone());
        let mut guard = 0;
        while let Some(p) = cur {
            guard += 1;
            if guard > 256 {
                break;
            }
            if p.borrow().has_own(k) {
                return true;
            }
            if let Kind::Host(getter, _) = &p.borrow().kind {
                if getter(k).is_some() {
                    return true;
                }
            }
            cur = self.proto_of(&p);
        }
        false
    }

    pub fn define_accessor(&mut self, o: &Value, key: &str, get: Option<Value>, set: Option<Value>) {
        if let Value::Obj(ob) = o {
            let mut b = ob.borrow_mut();
            b.props.retain(|(n, _)| &**n != key);
            match b.accessors.iter_mut().find(|a| &*a.name == key) {
                Some(a) => {
                    if get.is_some() {
                        a.get = get;
                    }
                    if set.is_some() {
                        a.set = set;
                    }
                }
                None => b.accessors.push(Accessor { name: Rc::from(key), get, set }),
            }
        }
    }

    /// Own enumerable string keys in order (integer keys first).
    pub fn own_keys(&self, v: &Value) -> Vec<String> {
        let mut keys = self.own_keys_all(v);
        if let Value::Obj(o) = v {
            let b = o.borrow();
            if !b.attrs.is_empty() {
                keys.retain(|k| b.flags(k) & NON_ENUM == 0);
            }
        }
        keys
    }

    /// Own string keys in order, enumerable or not.
    pub fn own_keys_all(&self, v: &Value) -> Vec<String> {
        let Value::Obj(o) = v else {
            if let Value::Str(s) = v {
                return (0..s.chars().count()).map(|i| i.to_string()).collect();
            }
            return Vec::new();
        };
        let b = o.borrow();
        let mut keys: Vec<String> = Vec::new();
        if let Kind::Array(a) = &b.kind {
            keys.extend((0..a.len()).map(|i| i.to_string()));
        }
        let mut ints: Vec<(u64, String)> = Vec::new();
        let mut strs = Vec::new();
        for (k, _) in &b.props {
            if k.starts_with('\u{0}') {
                continue;
            }
            match k.parse::<u64>() {
                Ok(i) if i.to_string() == **k => ints.push((i, k.to_string())),
                _ => strs.push(k.to_string()),
            }
        }
        ints.sort();
        keys.extend(ints.into_iter().map(|x| x.1));
        keys.extend(strs);
        for a in &b.accessors {
            if !a.name.starts_with('\u{0}') {
                keys.push(a.name.to_string());
            }
        }
        keys
    }

    // -----------------------------------------------------------------
    // Calls

    pub fn call(&mut self, f: &Value, this: Value, args: Vec<Value>) -> Result<Value, Value> {
        let Value::Obj(fo) = f else { return Err(self.type_error(&format!("{} is not a function", f.to_str()))) };
        let _deep = Deep::begin();
        self.depth += 1;
        if self.depth > 200 {
            self.depth -= 1;
            return Err(self.make_error("RangeError", "maximum call stack size exceeded"));
        }
        let kind = match &fo.borrow().kind {
            Kind::Native(n) => Ok(n.clone()),
            Kind::Func(c) => Err(c.clone()),
            _ => {
                self.depth -= 1;
                return Err(self.type_error("not a function"));
            }
        };
        let r = match kind {
            Ok(n) => n(self, this, args),
            Err(c) => {
                if c.class.is_some() {
                    self.depth -= 1;
                    return Err(self.type_error("class constructors must be invoked with 'new'"));
                }
                self.call_closure(&c, this, args, Value::Undef)
            }
        };
        self.depth -= 1;
        r
    }

    /// Sets up a function scope with the parameters bound.
    fn enter(&mut self, c: &Rc<Closure>, this: Value, args: Vec<Value>, new_target: Value) -> Result<(Rc<Scope>, Rc<Fctx>), Value> {
        let def = &c.def;
        let scope = Scope::new_func(Some(c.scope.clone()));
        let fctx = match &c.lexical {
            Some(l) => l.clone(),
            None => Rc::new(Fctx { this, home: c.home.clone(), new_target, class: c.class.clone() }),
        };
        if def.simple {
            for (i, p) in def.params.iter().enumerate() {
                if let Pattern::Ident(n) = &p.pat {
                    scope.declare(n, args.get(i).cloned().unwrap_or(Value::Undef));
                }
            }
        }
        if !def.kind.is_arrow() && def.uses_arguments {
            scope.declare("arguments", new_obj("Arguments", Kind::Array(args.clone())));
        }
        if !def.simple {
            for (i, p) in def.params.iter().enumerate() {
                let v = if p.rest {
                    new_array(args.get(i..).map(|s| s.to_vec()).unwrap_or_default())
                } else {
                    let mut v = args.get(i).cloned().unwrap_or(Value::Undef);
                    if matches!(v, Value::Undef) {
                        if let Some(d) = &p.default {
                            v = self.expr(d, &scope, &fctx)?;
                            self.name_anonymous(&v, &p.pat);
                        }
                    }
                    v
                };
                self.bind(&p.pat, v, &scope, &fctx, Bind::Decl(VarKind::Let))?;
            }
        }
        self.hoist(&def.body, &scope, true);
        Ok((scope, fctx))
    }

    pub(crate) fn call_closure(&mut self, c: &Rc<Closure>, this: Value, args: Vec<Value>, new_target: Value) -> Result<Value, Value> {
        let (scope, fctx) = self.enter(c, this, args, new_target)?;
        if c.def.kind.is_generator() || c.def.kind.is_async() {
            return self.start_coroutine(c, scope, fctx);
        }
        match self.stmts(&c.def.body, &scope, &fctx)? {
            Flow::Return(v) => Ok(v),
            _ => Ok(Value::Undef),
        }
    }

    /// `new F(args)` with `new.target`.
    pub fn construct(&mut self, f: &Value, args: Vec<Value>, new_target: &Value) -> Result<Value, Value> {
        let Value::Obj(fo) = f else { return Err(self.type_error(&format!("{} is not a constructor", f.to_str()))) };
        let kind = match &fo.borrow().kind {
            Kind::Func(c) => Ok(c.clone()),
            Kind::Native(n) => Err(n.clone()),
            _ => return Err(self.type_error("not a constructor")),
        };
        let proto = self.get_r(new_target, "prototype")?;
        let o = new_obj("Object", Kind::Plain);
        if let (Value::Obj(ob), Value::Obj(p)) = (&o, &proto) {
            ob.borrow_mut().proto = Some(p.clone());
        }
        match kind {
            Ok(c) => {
                if c.def.kind.is_arrow() || (c.def.kind == FnKind::Method && c.class.is_none()) || c.def.kind.is_generator() || c.def.kind.is_async() {
                    return Err(self.type_error("not a constructor"));
                }
                self.depth += 1;
                if self.depth > 200 {
                    self.depth -= 1;
                    return Err(self.make_error("RangeError", "maximum call stack size exceeded"));
                }
                let r = self.construct_closure(&c, o.clone(), args, new_target.clone());
                self.depth -= 1;
                let r = r?;
                Ok(if matches!(r, Value::Obj(_)) { r } else { o })
            }
            Err(n) => {
                let r = n(self, o.clone(), args)?;
                Ok(if matches!(r, Value::Obj(_)) { r } else { o })
            }
        }
    }

    fn construct_closure(&mut self, c: &Rc<Closure>, this: Value, args: Vec<Value>, new_target: Value) -> Result<Value, Value> {
        if let Some(cls) = &c.class {
            if cls.parent.is_none() {
                self.init_fields(cls, &this)?;
            }
            if cls.default_ctor {
                if let Some(p) = cls.parent.clone() {
                    self.super_construct(&p, &this, args, &new_target)?;
                    self.init_fields(cls, &this)?;
                }
                return Ok(Value::Undef);
            }
        }
        let (scope, fctx) = self.enter(c, this, args, new_target)?;
        match self.stmts(&c.def.body, &scope, &fctx)? {
            Flow::Return(v) => Ok(v),
            _ => Ok(Value::Undef),
        }
    }

    /// Runs the parent constructor on `this` (`super(...)`).
    fn super_construct(&mut self, parent: &Value, this: &Value, args: Vec<Value>, new_target: &Value) -> Result<(), Value> {
        let kind = match parent {
            Value::Obj(p) => match &p.borrow().kind {
                Kind::Func(c) => Ok(c.clone()),
                Kind::Native(n) => Err(n.clone()),
                _ => return Err(self.type_error("super constructor is not a constructor")),
            },
            _ => return Err(self.type_error("super constructor is not a constructor")),
        };
        let r = match kind {
            Ok(c) => self.construct_closure(&c, this.clone(), args, new_target.clone())?,
            Err(n) => n(self, this.clone(), args)?,
        };
        if let (Value::Obj(r), Value::Obj(t)) = (&r, this) {
            if !Rc::ptr_eq(r, t) {
                Self::adopt(t, r);
            }
        }
        Ok(())
    }

    /// Takes over the internal state and properties of a built-in result.
    fn adopt(this: &ObjRc, from: &ObjRc) {
        let mut fr = from.borrow_mut();
        let mut t = this.borrow_mut();
        t.kind = std::mem::replace(&mut fr.kind, Kind::Plain);
        t.class = fr.class;
        let attrs = std::mem::take(&mut fr.attrs);
        for (k, v) in fr.props.drain(..) {
            if !t.props.iter().any(|(n, _)| *n == k) {
                if let Some((_, f)) = attrs.iter().find(|(n, _)| *n == k) {
                    t.attrs.push((k.clone(), *f));
                }
                t.props.push((k, v));
            }
        }
    }

    fn init_fields(&mut self, cls: &Rc<ClassInfo>, this: &Value) -> Result<(), Value> {
        if cls.fields.is_empty() {
            return Ok(());
        }
        let f = Rc::new(Fctx { this: this.clone(), home: Some(cls.proto.clone()), new_target: Value::Undef, class: Some(cls.clone()) });
        for (name, init) in &cls.fields {
            let v = match init {
                Some(e) => self.expr(e, &cls.scope, &f)?,
                None => Value::Undef,
            };
            if let Value::Obj(o) = this {
                o.borrow_mut().set_own(name, v);
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Classes

    /// Makes every property of the built-in objects non-enumerable, as
    /// they are in a real engine (for-in and Object.keys skip them).
    fn hide_builtin_props(&mut self) {
        let mut todo: Vec<ObjRc> = vec![
            self.string_proto.clone(),
            self.array_proto.clone(),
            self.number_proto.clone(),
            self.bigint_proto.clone(),
            self.boolean_proto.clone(),
            self.regexp_proto.clone(),
            self.date_proto.clone(),
            self.function_proto.clone(),
            self.object_proto.clone(),
            self.error_proto.clone(),
            self.map_proto.clone(),
            self.set_proto.clone(),
            self.promise_proto.clone(),
            self.generator_proto.clone(),
            self.async_generator_proto.clone(),
        ];
        todo.extend(self.global.vars.borrow().values().filter_map(|v| v.as_obj().cloned()));
        let mut seen: Vec<*const RefCell<Obj>> = Vec::new();
        while let Some(o) = todo.pop() {
            if seen.contains(&Rc::as_ptr(&o)) {
                continue;
            }
            seen.push(Rc::as_ptr(&o));
            if matches!(o.borrow().kind, Kind::Host(..)) {
                continue;
            }
            let mut b = o.borrow_mut();
            let names: Vec<Rc<str>> = b.props.iter().map(|(k, _)| k.clone()).chain(b.accessors.iter().map(|a| a.name.clone())).collect();
            for n in names {
                let f = b.flags(&n);
                b.set_flags(&n, f | NON_ENUM);
            }
            for (_, v) in &b.props {
                if let Value::Obj(c) = v {
                    todo.push(c.clone());
                }
            }
            if let Some(p) = &b.proto {
                todo.push(p.clone());
            }
        }
    }

    fn make_class(&mut self, def: &Rc<ClassDef>, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<Value, Value> {
        let parent = match &def.extends {
            Some(e) => Some(self.expr(e, scope, f)?),
            None => None,
        };
        let proto = mk_proto();
        match &parent {
            Some(Value::Null) => proto.borrow_mut().class = "NullProto",
            Some(p) => {
                if !p.is_callable() {
                    return Err(self.type_error("class extends value is not a constructor or null"));
                }
                if let Value::Obj(pp) = self.get_r(p, "prototype")? {
                    proto.borrow_mut().proto = Some(pp);
                }
            }
            None => {}
        }
        let cscope = Scope::new(Some(scope.clone()));
        let proto_v = Value::Obj(proto.clone());
        // Instance fields (keys evaluated now).
        let mut fields = Vec::new();
        for m in &def.members {
            if let (false, MemberKind::Field(init)) = (m.is_static, &m.kind) {
                let k = self.prop_key(&m.key, &cscope, f)?;
                fields.push((Rc::from(k.as_str()), init.clone()));
            }
        }
        let info = Rc::new(ClassInfo { parent: parent.clone().filter(|p| !matches!(p, Value::Null)), fields, scope: cscope.clone(), proto: proto.clone(), default_ctor: def.constructor.is_none() });
        let ctor_def = def.constructor.clone().unwrap_or_else(|| Rc::new(FuncDef { name: def.name.clone(), params: vec![], body: Rc::new(vec![]), kind: FnKind::Normal, simple: true, uses_arguments: false, resumable: false }));
        let closure = Closure { def: ctor_def, scope: cscope.clone(), lexical: None, home: Some(proto.clone()), class: Some(info) };
        let ctor = new_obj("Function", Kind::Func(Rc::new(closure)));
        if let Value::Obj(co) = &ctor {
            let mut b = co.borrow_mut();
            b.props.push((Rc::from("prototype"), proto_v.clone()));
            b.props.push((Rc::from("name"), Value::str(def.name.as_deref().unwrap_or(""))));
            b.set_flags("prototype", NON_ENUM | READ_ONLY | NON_CONFIG);
            b.set_flags("name", NON_ENUM | READ_ONLY);
            if let Some(Value::Obj(p)) = &parent {
                b.proto = Some(p.clone());
            }
        }
        proto.borrow_mut().props.push((Rc::from("\u{0}constructor"), ctor.clone()));
        if let Some(n) = &def.name {
            cscope.declare_const(n, ctor.clone());
        }
        let ctor_obj = ctor.as_obj().cloned();
        let mut static_blocks = Vec::new();
        for m in &def.members {
            let target = if m.is_static { ctor.clone() } else { proto_v.clone() };
            let home = if m.is_static { ctor_obj.clone() } else { Some(proto.clone()) };
            match &m.kind {
                MemberKind::Field(_) if !m.is_static => {}
                MemberKind::Field(init) => static_blocks.push((m, init.clone())),
                MemberKind::Method(fd) => {
                    let k = self.prop_key(&m.key, &cscope, f)?;
                    let fv = self.make_function(fd, &cscope, None, home);
                    if k == "\u{0}static" {
                        static_blocks.push((m, None));
                        if let Value::Obj(t) = &target {
                            t.borrow_mut().props.push((Rc::from("\u{0}staticblock"), fv));
                        }
                    } else if let Value::Obj(t) = &target {
                        // Class methods are not enumerable.
                        let mut t = t.borrow_mut();
                        t.force_own(&k, fv);
                        t.set_flags(&k, NON_ENUM);
                    }
                }
                MemberKind::Getter(fd) | MemberKind::Setter(fd) => {
                    let k = self.prop_key(&m.key, &cscope, f)?;
                    let fv = self.make_function(fd, &cscope, None, home);
                    if matches!(m.kind, MemberKind::Getter(_)) {
                        self.define_accessor(&target, &k, Some(fv), None);
                    } else {
                        self.define_accessor(&target, &k, None, Some(fv));
                    }
                    if let Value::Obj(t) = &target {
                        t.borrow_mut().set_flags(&k, NON_ENUM);
                    }
                }
            }
        }
        // Static fields and blocks run in order with `this` = the class.
        let sf = Rc::new(Fctx { this: ctor.clone(), home: ctor_obj.clone(), new_target: Value::Undef, class: None });
        let mut blocks: Vec<Value> = match &ctor {
            Value::Obj(o) => {
                let mut b = o.borrow_mut();
                let v: Vec<Value> = b.props.iter().filter(|(k, _)| &**k == "\u{0}staticblock").map(|(_, v)| v.clone()).collect();
                b.props.retain(|(k, _)| &**k != "\u{0}staticblock");
                v
            }
            _ => Vec::new(),
        };
        blocks.reverse();
        for (m, init) in static_blocks {
            if let MemberKind::Method(_) = &m.kind {
                if let Some(b) = blocks.pop() {
                    if let Value::Obj(o) = &b {
                        let c = match &o.borrow().kind {
                            Kind::Func(c) => c.clone(),
                            _ => continue,
                        };
                        self.call_closure(&c, ctor.clone(), vec![], Value::Undef)?;
                    }
                }
                continue;
            }
            let k = self.prop_key(&m.key, &cscope, f)?;
            let v = match init {
                Some(e) => self.expr(&e, &cscope, &sf)?,
                None => Value::Undef,
            };
            self.put_r(&ctor, &k, v)?;
        }
        Ok(ctor)
    }

    // -----------------------------------------------------------------
    // Expressions

    pub(crate) fn arith(&mut self, op: &str, a: &Value, b: &Value) -> Result<Value, Value> {
        let hint = if op == "+" { "default" } else { "number" };
        let a = self.to_prim_hint(a, hint)?;
        let b = self.to_prim_hint(b, hint)?;
        if a.type_of() == "symbol" || b.type_of() == "symbol" {
            return Err(self.type_error("cannot convert a Symbol value"));
        }
        if op == "+" && (matches!(a, Value::Str(_)) || matches!(b, Value::Str(_))) {
            return Ok(Value::str(&(a.to_str() + &b.to_str())));
        }
        match (&a, &b) {
            (Value::BigInt(x), Value::BigInt(y)) => return self.bigint_op(op, x, y),
            (Value::BigInt(_), _) | (_, Value::BigInt(_)) => return Err(self.type_error("cannot mix BigInt and other types, use explicit conversions")),
            _ => {}
        }
        let (x, y) = (a.to_num(), b.to_num());
        let i = |v: f64| if v.is_finite() { (v.trunc() as i64) as i32 } else { 0 };
        Ok(Value::Num(match op {
            "+" => x + y,
            "-" => x - y,
            "*" => x * y,
            "/" => x / y,
            "%" => x % y,
            "**" => {
                if y.is_nan() || ((x == 1.0 || x == -1.0) && y.is_infinite()) {
                    f64::NAN
                } else {
                    x.powf(y)
                }
            }
            "&" => (i(x) & i(y)) as f64,
            "|" => (i(x) | i(y)) as f64,
            "^" => (i(x) ^ i(y)) as f64,
            "<<" => (i(x).wrapping_shl(i(y) as u32 & 31)) as f64,
            ">>" => (i(x) >> (i(y) as u32 & 31)) as f64,
            ">>>" => (((if x.is_finite() { x.trunc() as i64 } else { 0 }) as u32) >> (i(y) as u32 & 31)) as f64,
            _ => f64::NAN,
        }))
    }

    fn bigint_op(&mut self, op: &str, x: &bigint::BigInt, y: &bigint::BigInt) -> Result<Value, Value> {
        let r = match op {
            "+" => x.add(y),
            "-" => x.sub(y),
            "*" => x.mul(y).ok_or_else(|| self.make_error("RangeError", "maximum BigInt size exceeded"))?,
            "/" | "%" => match x.divrem(y) {
                Some((q, r)) => {
                    if op == "/" {
                        q
                    } else {
                        r
                    }
                }
                None => return Err(self.make_error("RangeError", "division by zero")),
            },
            "**" => match y.is_negative() {
                true => return Err(self.make_error("RangeError", "exponent must be non-negative")),
                false => x.pow(y).ok_or_else(|| self.make_error("RangeError", "maximum BigInt size exceeded"))?,
            },
            "&" => x.and(y),
            "|" => x.or(y),
            "^" => x.xor(y),
            "<<" => x.shl(y).ok_or_else(|| self.make_error("RangeError", "maximum BigInt size exceeded"))?,
            ">>" => x.shr(y),
            ">>>" => return Err(self.type_error("BigInts have no unsigned right shift, use >> instead")),
            _ => return Err(self.type_error("invalid BigInt operation")),
        };
        Ok(Value::BigInt(Rc::new(r)))
    }

    /// `++` / `--` on a value already converted to a primitive.
    fn step_value(&mut self, old: &Value, inc: bool) -> Value {
        match old {
            Value::BigInt(b) => {
                let one = bigint::BigInt::from_i64(1);
                Value::BigInt(Rc::new(if inc { b.add(&one) } else { b.sub(&one) }))
            }
            v => {
                let n = v.to_num();
                Value::Num(if inc { n + 1.0 } else { n - 1.0 })
            }
        }
    }

    /// ToBigInt (`from_number`: also integral numbers, as BigInt() does).
    pub fn to_bigint(&mut self, v: &Value, from_number: bool) -> Result<Value, Value> {
        let p = self.to_prim_hint(v, "number")?;
        let b = match &p {
            Value::BigInt(_) => return Ok(p),
            Value::Num(n) if from_number => match bigint::BigInt::from_f64(*n) {
                Some(b) => b,
                None => return Err(self.make_error("RangeError", &format!("the number {} cannot be converted to a BigInt because it is not an integer", num_to_str(*n)))),
            },
            Value::Bool(b) => bigint::BigInt::from_i64(*b as i64),
            Value::Str(s) if !s.starts_with(SYM) => match bigint::BigInt::parse(s) {
                Some(b) => b,
                None => return Err(self.make_error("SyntaxError", &format!("cannot convert {s} to a BigInt"))),
            },
            other => return Err(self.type_error(&format!("cannot convert {} to a BigInt", other.to_str()))),
        };
        Ok(Value::BigInt(Rc::new(b)))
    }

    /// ToNumeric: a number or a BigInt.
    fn to_numeric(&mut self, v: &Value) -> Result<Value, Value> {
        let p = self.to_prim_hint(v, "number")?;
        if p.type_of() == "symbol" {
            return Err(self.type_error("cannot convert a Symbol value to a number"));
        }
        Ok(match p {
            Value::BigInt(_) => p,
            p => Value::Num(p.to_num()),
        })
    }

    /// ToPrimitive: valueOf / toString on objects (Date prefers strings).
    pub fn to_primitive(&mut self, v: &Value) -> Result<Value, Value> {
        self.to_prim_hint(v, "default")
    }

    /// ToPrimitive with a hint: "default", "number" or "string".
    pub fn to_prim_hint(&mut self, v: &Value, hint: &str) -> Result<Value, Value> {
        let Value::Obj(o) = v else { return Ok(v.clone()) };
        let (fast, is_date) = {
            let b = o.borrow();
            if let Kind::Boxed(x) = &b.kind {
                if b.proto.is_none() {
                    return Ok(x.clone());
                }
            }
            (matches!(b.kind, Kind::Array(_) | Kind::Func(_) | Kind::Native(_) | Kind::RegExp(_)) && b.proto.is_none() && b.accessors.is_empty() && b.get_own("valueOf").is_none() && b.get_own("toString").is_none(), matches!(b.kind, Kind::Date(_)))
        };
        if fast {
            return Ok(Value::str(&v.to_str()));
        }
        let to_prim = self.get_r(v, &format!("{SYM}toPrimitive"))?;
        if to_prim.is_callable() {
            let r = self.call(&to_prim, v.clone(), vec![Value::str(hint)])?;
            if matches!(r, Value::Obj(_)) {
                return Err(self.type_error("Symbol.toPrimitive returned an object"));
            }
            return Ok(r);
        }
        let as_string = hint == "string" || (hint == "default" && is_date);
        let order: [&str; 2] = if as_string { ["toString", "valueOf"] } else { ["valueOf", "toString"] };
        for m in order {
            let fv = self.get_r(v, m)?;
            if fv.is_callable() {
                let r = self.call(&fv, v.clone(), vec![])?;
                if !matches!(r, Value::Obj(_)) {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("cannot convert object to primitive value"))
    }

    fn compare(&mut self, op: &str, a: &Value, b: &Value) -> Result<bool, Value> {
        let a = self.to_prim_hint(a, "number")?;
        let b = self.to_prim_hint(b, "number")?;
        if let (Value::Str(x), Value::Str(y)) = (&a, &b) {
            return Ok(match op {
                "<" => x < y,
                ">" => x > y,
                "<=" => x <= y,
                _ => x >= y,
            });
        }
        // BigInt against BigInt, a number or a numeric string.
        let ord = match (&a, &b) {
            (Value::BigInt(x), Value::BigInt(y)) => Some(Some(x.cmp(y))),
            (Value::BigInt(x), Value::Str(s)) => Some(bigint::BigInt::parse(s).map(|y| x.cmp(&y))),
            (Value::Str(s), Value::BigInt(y)) => Some(bigint::BigInt::parse(s).map(|x| x.cmp(y))),
            (Value::BigInt(x), o) => Some(x.cmp_f64(o.to_num())),
            (o, Value::BigInt(y)) => Some(y.cmp_f64(o.to_num()).map(|c| c.reverse())),
            _ => None,
        };
        if let Some(ord) = ord {
            use std::cmp::Ordering::*;
            return Ok(match (op, ord) {
                (_, None) => false,
                ("<", Some(o)) => o == Less,
                (">", Some(o)) => o == Greater,
                ("<=", Some(o)) => o != Greater,
                (_, Some(o)) => o != Less,
            });
        }
        let (x, y) = (a.to_num(), b.to_num());
        Ok(match op {
            "<" => x < y,
            ">" => x > y,
            "<=" => x <= y,
            _ => x >= y,
        })
    }

    fn instance_of(&mut self, v: &Value, c: &Value) -> Result<bool, Value> {
        if !c.is_callable() {
            return Err(self.type_error("right-hand side of 'instanceof' is not callable"));
        }
        let hi = self.get_r(c, &format!("{SYM}hasInstance"))?;
        if hi.is_callable() {
            return Ok(self.call(&hi, c.clone(), vec![v.clone()])?.truthy());
        }
        let Value::Obj(o) = v else { return Ok(false) };
        let Value::Obj(pr) = self.get_r(c, "prototype")? else { return Ok(false) };
        let mut p = self.proto_of(o);
        let mut guard = 0;
        while let Some(po) = p {
            guard += 1;
            if guard > 256 {
                break;
            }
            if Rc::ptr_eq(&po, &pr) {
                return Ok(true);
            }
            p = self.proto_of(&po);
        }
        Ok(false)
    }

    fn eval_args(&mut self, args: &[Expr], scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<Vec<Value>, Value> {
        let mut av = Vec::with_capacity(args.len());
        for a in args {
            match a {
                Expr::Spread(e) => {
                    let v = self.expr(e, scope, f)?;
                    av.extend(self.collect(&v)?);
                }
                e => av.push(self.expr(e, scope, f)?),
            }
        }
        Ok(av)
    }

    fn member_key(&mut self, k: &Expr, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<String, Value> {
        if let Expr::Str(s) = k {
            return Ok(s.to_string());
        }
        let kv = self.expr(k, scope, f)?;
        let kv = self.to_prim_hint(&kv, "string")?;
        Ok(self.to_key(&kv))
    }

    fn super_lookup(&mut self, key: &str, f: &Rc<Fctx>) -> Result<Value, Value> {
        let start = f.home.as_ref().and_then(|h| self.proto_of(h));
        let this = f.this.clone();
        self.lookup_chain(start, key, &this)
    }

    /// Evaluates a member/call chain; None when an optional link short-circuits.
    fn chain(&mut self, e: &Expr, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<Option<Value>, Value> {
        match e {
            Expr::Member(o, k, opt) => {
                let Some(ov) = self.chain(o, scope, f)? else { return Ok(None) };
                if *opt && ov.is_nullish() {
                    return Ok(None);
                }
                let key = self.member_key(k, scope, f)?;
                if ov.is_nullish() {
                    return Err(self.type_error(&format!("cannot read properties of {} (reading '{key}')", ov.to_str())));
                }
                Ok(Some(self.get_r(&ov, &key)?))
            }
            Expr::Call(callee, args, opt) => {
                let (fv, this) = match &**callee {
                    Expr::Member(o, k, mopt) => {
                        let Some(ov) = self.chain(o, scope, f)? else { return Ok(None) };
                        if *mopt && ov.is_nullish() {
                            return Ok(None);
                        }
                        let key = self.member_key(k, scope, f)?;
                        if ov.is_nullish() {
                            return Err(self.type_error(&format!("cannot read properties of {} (reading '{key}')", ov.to_str())));
                        }
                        (self.get_r(&ov, &key)?, ov)
                    }
                    other => match self.chain(other, scope, f)? {
                        Some(v) => (v, Value::Undef),
                        None => return Ok(None),
                    },
                };
                if *opt && fv.is_nullish() {
                    return Ok(None);
                }
                let av = self.eval_args(args, scope, f)?;
                if !fv.is_callable() {
                    return Err(self.type_error(&format!("{} is not a function", describe_callee(callee))));
                }
                Ok(Some(self.call(&fv, this, av)?))
            }
            other => Ok(Some(self.expr(other, scope, f)?)),
        }
    }

    pub(crate) fn expr(&mut self, e: &Expr, scope: &Rc<Scope>, f: &Rc<Fctx>) -> Result<Value, Value> {
        self.tick()?;
        self.room()?;
        Ok(match e {
            Expr::Num(n) => Value::Num(*n),
            Expr::BigInt(b) => Value::BigInt(b.clone()),
            Expr::Str(s) => Value::Str(s.clone()),
            Expr::Bool(b) => Value::Bool(*b),
            Expr::Null => Value::Null,
            Expr::Undef => Value::Undef,
            Expr::Template(strs, es) => {
                let mut s = String::new();
                for (i, part) in strs.iter().enumerate() {
                    s.push_str(part);
                    if let Some(x) = es.get(i) {
                        let v = self.expr(x, scope, f)?;
                        let v = self.to_prim_hint(&v, "string")?;
                        if v.type_of() == "symbol" {
                            return Err(self.type_error("cannot convert a Symbol value to a string"));
                        }
                        s.push_str(&v.to_str());
                    }
                }
                Value::str(&s)
            }
            Expr::Tagged(tag, cooked, raw, es) => {
                let (fv, this) = match &**tag {
                    Expr::Member(o, k, _) => {
                        let ov = self.expr(o, scope, f)?;
                        let key = self.member_key(k, scope, f)?;
                        (self.get_r(&ov, &key)?, ov)
                    }
                    t => (self.expr(t, scope, f)?, Value::Undef),
                };
                // One frozen strings array per call site (GetTemplateObject).
                let site = raw.first().map(|r| Rc::as_ptr(r) as *const u8 as usize).unwrap_or(0);
                let cached = self.template_cache.get(&site).filter(|(r, _)| raw.first().is_some_and(|x| Rc::ptr_eq(x, r))).map(|x| x.1.clone());
                let strings = match cached {
                    Some(v) => v,
                    None => {
                        let strings = new_array(cooked.iter().map(|s| Value::Str(s.clone())).collect());
                        let raws = new_array(raw.iter().map(|s| Value::Str(s.clone())).collect());
                        if let (Value::Obj(o), Value::Obj(r)) = (&strings, &raws) {
                            r.borrow_mut().frozen = true;
                            let mut b = o.borrow_mut();
                            b.props.push((Rc::from("raw"), raws.clone()));
                            b.set_flags("raw", NON_ENUM | READ_ONLY | NON_CONFIG);
                            b.frozen = true;
                        }
                        if let Some(r) = raw.first() {
                            self.template_cache.insert(site, (r.clone(), strings.clone()));
                        }
                        strings
                    }
                };
                let mut args = vec![strings];
                for x in es {
                    args.push(self.expr(x, scope, f)?);
                }
                self.call(&fv, this, args)?
            }
            Expr::Regex(p, fl) => match regex::Regex::new(p, fl) {
                Ok(r) => self.make_regexp(r),
                Err(e) => return Err(self.make_error("SyntaxError", &e)),
            },
            Expr::This => f.this.clone(),
            Expr::NewTarget => f.new_target.clone(),
            Expr::Ident(n) => match scope.lookup(n) {
                Some(v) => v,
                None => match &**n {
                    "undefined" => Value::Undef,
                    _ => return Err(self.make_error("ReferenceError", &format!("{n} is not defined"))),
                },
            },
            Expr::Array(items) => new_array(self.eval_args(items, scope, f)?),
            Expr::Object(props) => {
                let o = new_obj("Object", Kind::Plain);
                let home = o.as_obj().cloned();
                for p in props {
                    match p {
                        Prop::Value(k, ve) => {
                            let key = self.prop_key(k, scope, f)?;
                            let v = match ve {
                                Expr::Func(def) if !def.kind.is_arrow() && (def.kind == FnKind::Method || def.name.is_none() || def.kind.is_generator()) => {
                                    let fv = self.make_function(def, scope, Some(f.clone()), home.clone());
                                    if def.name.is_none() {
                                        self.name_anonymous(&fv, &Pattern::Ident(Rc::from(key.as_str())));
                                    }
                                    fv
                                }
                                ve => {
                                    let v = self.expr(ve, scope, f)?;
                                    self.name_anonymous(&v, &Pattern::Ident(Rc::from(key.as_str())));
                                    v
                                }
                            };
                            if key == "__proto__" && matches!(k, PropKey::Static(_)) {
                                if let (Value::Obj(ob), Value::Obj(p)) = (&o, &v) {
                                    ob.borrow_mut().proto = Some(p.clone());
                                } else if let (Value::Obj(ob), Value::Null) = (&o, &v) {
                                    ob.borrow_mut().class = "NullProto";
                                }
                                continue;
                            }
                            if let Value::Obj(ob) = &o {
                                ob.borrow_mut().accessors.retain(|a| *a.name != *key);
                                ob.borrow_mut().set_own(&key, v);
                            }
                        }
                        Prop::Getter(k, def) => {
                            let key = self.prop_key(k, scope, f)?;
                            let g = self.make_function(def, scope, None, home.clone());
                            self.define_accessor(&o, &key, Some(g), None);
                        }
                        Prop::Setter(k, def) => {
                            let key = self.prop_key(k, scope, f)?;
                            let s = self.make_function(def, scope, None, home.clone());
                            self.define_accessor(&o, &key, None, Some(s));
                        }
                        Prop::Spread(e) => {
                            let v = self.expr(e, scope, f)?;
                            for k in self.own_keys(&v) {
                                let x = self.get_r(&v, &k)?;
                                if let Value::Obj(ob) = &o {
                                    ob.borrow_mut().set_own(&k, x);
                                }
                            }
                        }
                    }
                }
                o
            }
            Expr::Func(def) => {
                if let Some(n) = def.name.as_ref().filter(|_| !def.kind.is_arrow()) {
                    // Named function expressions can refer to themselves.
                    let s = Scope::new(Some(scope.clone()));
                    let fv = self.make_function(def, &s, Some(f.clone()), None);
                    s.declare(n, fv.clone());
                    fv
                } else {
                    self.make_function(def, scope, Some(f.clone()), f.home.clone().filter(|_| def.kind.is_arrow()))
                }
            }
            Expr::Class(def) => self.make_class(def, scope, f)?,
            Expr::Spread(_) => return Err(self.make_error("SyntaxError", "unexpected spread")),
            Expr::Unary(op, a) => {
                if *op == "typeof" {
                    if let Expr::Ident(n) = &**a {
                        return Ok(Value::str(scope.lookup(n).map(|v| v.type_of()).unwrap_or("undefined")));
                    }
                    let v = self.expr(a, scope, f)?;
                    return Ok(Value::str(v.type_of()));
                }
                if *op == "delete" {
                    return Ok(Value::Bool(match &**a {
                        Expr::Member(o, k, _) => {
                            let ov = self.expr(o, scope, f)?;
                            let key = self.member_key(k, scope, f)?;
                            match ov {
                                Value::Obj(ob) => {
                                    let mut b = ob.borrow_mut();
                                    if b.frozen || b.flags(&key) & NON_CONFIG != 0 {
                                        false
                                    } else {
                                        b.set_flags(&key, 0);
                                        b.props.retain(|(n, _)| **n != *key);
                                        b.accessors.retain(|x| *x.name != *key);
                                        if let (Kind::Array(arr), Ok(i)) = (&mut b.kind, key.parse::<usize>()) {
                                            if i < arr.len() {
                                                arr[i] = Value::Undef;
                                            }
                                        }
                                        true
                                    }
                                }
                                _ => true,
                            }
                        }
                        Expr::Chain(inner) => {
                            let _ = self.chain(inner, scope, f)?;
                            true
                        }
                        _ => true,
                    }));
                }
                let v = self.expr(a, scope, f)?;
                match *op {
                    "!" => Value::Bool(!v.truthy()),
                    "-" => match self.to_numeric(&v)? {
                        Value::BigInt(b) => Value::BigInt(Rc::new(b.neg())),
                        n => Value::Num(-n.to_num()),
                    },
                    "+" => match self.to_numeric(&v)? {
                        Value::BigInt(_) => return Err(self.type_error("cannot convert a BigInt value to a number")),
                        n => n,
                    },
                    "~" => match self.to_numeric(&v)? {
                        Value::BigInt(b) => Value::BigInt(Rc::new(b.not())),
                        n => {
                            let n = n.to_num();
                            Value::Num(!(if n.is_finite() { n.trunc() as i64 as i32 } else { 0 }) as f64)
                        }
                    },
                    _ => Value::Undef,
                }
            }
            Expr::Update(op, prefix, target) => {
                // Evaluate a member reference once.
                if let Expr::Member(o, k, _) = &**target {
                    let ov = self.expr(o, scope, f)?;
                    let key = self.member_key(k, scope, f)?;
                    let old = self.get_r(&ov, &key)?;
                    let old = self.to_numeric(&old)?;
                    let new = self.step_value(&old, *op == "++");
                    self.put_r(&ov, &key, new.clone())?;
                    return Ok(if *prefix { new } else { old });
                }
                let old = self.expr(target, scope, f)?;
                let old = self.to_numeric(&old)?;
                let new = self.step_value(&old, *op == "++");
                self.assign_to(target, new.clone(), scope, f)?;
                if *prefix {
                    new
                } else {
                    old
                }
            }
            Expr::Binary(op, a, b) => {
                match *op {
                    "&&" => {
                        let av = self.expr(a, scope, f)?;
                        return if av.truthy() { self.expr(b, scope, f) } else { Ok(av) };
                    }
                    "||" => {
                        let av = self.expr(a, scope, f)?;
                        return if av.truthy() { Ok(av) } else { self.expr(b, scope, f) };
                    }
                    "??" => {
                        let av = self.expr(a, scope, f)?;
                        return if av.is_nullish() { self.expr(b, scope, f) } else { Ok(av) };
                    }
                    _ => {}
                }
                let av = self.expr(a, scope, f)?;
                let bv = self.expr(b, scope, f)?;
                match *op {
                    "==" | "!=" => {
                        let (x, y) = match (&av, &bv) {
                            (Value::Obj(_), Value::Obj(_)) => (av.clone(), bv.clone()),
                            (Value::Obj(_), y) if !y.is_nullish() => (self.to_primitive(&av)?, bv.clone()),
                            (x, Value::Obj(_)) if !x.is_nullish() => (av.clone(), self.to_primitive(&bv)?),
                            _ => (av.clone(), bv.clone()),
                        };
                        Value::Bool(loose_eq(&x, &y) == (*op == "=="))
                    }
                    "===" => Value::Bool(strict_eq(&av, &bv)),
                    "!==" => Value::Bool(!strict_eq(&av, &bv)),
                    "<" | ">" | "<=" | ">=" => Value::Bool(self.compare(op, &av, &bv)?),
                    "in" => {
                        let Value::Obj(o) = &bv else { return Err(self.type_error(&format!("cannot use 'in' operator to search in {}", bv.to_str()))) };
                        let k = self.to_key(&av);
                        Value::Bool(self.has_property(o, &k))
                    }
                    "instanceof" => Value::Bool(self.instance_of(&av, &bv)?),
                    op => self.arith(op, &av, &bv)?,
                }
            }
            Expr::Assign(op, target, val) => {
                match *op {
                    "=" => {
                        // Member target: object and key before the value.
                        if let Expr::Member(o, k, _) = &**target {
                            let ov = self.expr(o, scope, f)?;
                            let key = self.member_key(k, scope, f)?;
                            let v = self.expr(val, scope, f)?;
                            if ov.is_nullish() {
                                return Err(self.type_error(&format!("cannot set properties of {} (setting '{key}')", ov.to_str())));
                            }
                            self.put_r(&ov, &key, v.clone())?;
                            return Ok(v);
                        }
                        let v = self.expr(val, scope, f)?;
                        if let Expr::Ident(n) = &**target {
                            self.name_anonymous(&v, &Pattern::Ident(n.clone()));
                        }
                        self.assign_to(target, v.clone(), scope, f)?;
                        return Ok(v);
                    }
                    "&&=" | "||=" | "??=" => {
                        let old = self.expr(target, scope, f)?;
                        let go = match *op {
                            "&&=" => old.truthy(),
                            "||=" => !old.truthy(),
                            _ => old.is_nullish(),
                        };
                        if !go {
                            return Ok(old);
                        }
                        let v = self.expr(val, scope, f)?;
                        self.assign_to(target, v.clone(), scope, f)?;
                        return Ok(v);
                    }
                    _ => {}
                }
                // Compound: evaluate the reference once.
                match &**target {
                    Expr::Member(o, k, _) => {
                        let ov = self.expr(o, scope, f)?;
                        let key = self.member_key(k, scope, f)?;
                        let old = self.get_r(&ov, &key)?;
                        let v = self.expr(val, scope, f)?;
                        let nv = self.arith(&op[..op.len() - 1], &old, &v)?;
                        self.put_r(&ov, &key, nv.clone())?;
                        nv
                    }
                    t => {
                        let old = self.expr(t, scope, f)?;
                        let v = self.expr(val, scope, f)?;
                        let nv = self.arith(&op[..op.len() - 1], &old, &v)?;
                        self.assign_to(t, nv.clone(), scope, f)?;
                        nv
                    }
                }
            }
            Expr::AssignPattern(p, val) => {
                let v = self.expr(val, scope, f)?;
                self.bind(p, v.clone(), scope, f, Bind::Assign)?;
                v
            }
            Expr::Cond(c, a, b) => {
                if self.expr(c, scope, f)?.truthy() {
                    self.expr(a, scope, f)?
                } else {
                    self.expr(b, scope, f)?
                }
            }
            Expr::Seq(v) => {
                let mut last = Value::Undef;
                for x in v {
                    last = self.expr(x, scope, f)?;
                }
                last
            }
            Expr::Chain(inner) => self.chain(inner, scope, f)?.unwrap_or(Value::Undef),
            Expr::Member(o, k, _) => {
                let ov = self.expr(o, scope, f)?;
                let key = self.member_key(k, scope, f)?;
                if ov.is_nullish() {
                    return Err(self.type_error(&format!("cannot read properties of {} (reading '{key}')", ov.to_str())));
                }
                self.get_r(&ov, &key)?
            }
            Expr::SuperMember(k) => {
                let key = self.member_key(k, scope, f)?;
                self.super_lookup(&key, f)?
            }
            Expr::Call(callee, args, _) => {
                let (fv, this_v) = match &**callee {
                    Expr::Member(o, k, _) => {
                        let ov = self.expr(o, scope, f)?;
                        let key = self.member_key(k, scope, f)?;
                        if ov.is_nullish() {
                            return Err(self.type_error(&format!("cannot read properties of {} (reading '{key}')", ov.to_str())));
                        }
                        (self.get_r(&ov, &key)?, ov)
                    }
                    Expr::SuperMember(k) => {
                        let key = self.member_key(k, scope, f)?;
                        (self.super_lookup(&key, f)?, f.this.clone())
                    }
                    other => (self.expr(other, scope, f)?, Value::Undef),
                };
                let av = self.eval_args(args, scope, f)?;
                if !fv.is_callable() {
                    return Err(self.type_error(&format!("{} is not a function", describe_callee(callee))));
                }
                self.call(&fv, this_v, av)?
            }
            Expr::CallThis(fe, te, args) => {
                let fv = self.expr(fe, scope, f)?;
                let tv = self.expr(te, scope, f)?;
                let av = self.eval_args(args, scope, f)?;
                if !fv.is_callable() {
                    return Err(self.type_error("not a function"));
                }
                self.call(&fv, tv, av)?
            }
            Expr::New(callee, args) => {
                let fv = self.expr(callee, scope, f)?;
                let av = self.eval_args(args, scope, f)?;
                if !fv.is_callable() {
                    return Err(self.type_error(&format!("{} is not a constructor", describe_callee(callee))));
                }
                self.construct(&fv, av, &fv)?
            }
            Expr::SuperCall(args) => {
                let av = self.eval_args(args, scope, f)?;
                let Some(cls) = f.class.clone() else { return Err(self.make_error("SyntaxError", "'super' keyword unexpected here")) };
                let Some(parent) = cls.parent.clone() else { return Ok(Value::Undef) };
                let this = f.this.clone();
                let nt = f.new_target.clone();
                self.super_construct(&parent, &this, av, &nt)?;
                self.init_fields(&cls, &this)?;
                Value::Undef
            }
            Expr::Yield(..) | Expr::Await(_) => return Err(self.make_error("SyntaxError", "yield/await outside a resumable function body")),
        })
    }

    /// A RegExp object for a compiled expression.
    pub fn make_regexp(&mut self, r: regex::Regex) -> Value {
        let (src, g, i, m) = (r.source.clone(), r.global, r.ignore_case, r.multiline);
        let flags = r.flags();
        let o = new_obj("RegExp", Kind::RegExp(Rc::new(r)));
        if let Value::Obj(ob) = &o {
            let mut b = ob.borrow_mut();
            b.props.push((Rc::from("source"), Value::str(&src)));
            b.props.push((Rc::from("flags"), Value::str(&flags)));
            b.props.push((Rc::from("global"), Value::Bool(g)));
            b.props.push((Rc::from("ignoreCase"), Value::Bool(i)));
            b.props.push((Rc::from("multiline"), Value::Bool(m)));
            b.props.push((Rc::from("sticky"), Value::Bool(flags.contains('y'))));
            b.props.push((Rc::from("dotAll"), Value::Bool(flags.contains('s'))));
            b.props.push((Rc::from("unicode"), Value::Bool(flags.contains('u'))));
            b.props.push((Rc::from("hasIndices"), Value::Bool(flags.contains('d'))));
            b.props.push((Rc::from("lastIndex"), Value::Num(0.0)));
        }
        o
    }
}

fn describe_callee(e: &Expr) -> String {
    match e {
        Expr::Ident(n) => n.to_string(),
        Expr::Member(o, k, _) => match &**k {
            Expr::Str(s) => format!("{}.{s}", describe_callee(o)),
            _ => format!("{}[…]", describe_callee(o)),
        },
        Expr::This => "this".into(),
        _ => "expression".into(),
    }
}

/// `var` names declared anywhere in a statement (not in nested functions).
fn hoist_vars(s: &Stmt, scope: &Rc<Scope>) {
    let mut names = Vec::new();
    collect_vars(s, &mut names);
    for n in names {
        if !scope.vars.borrow().contains_key(&n) {
            scope.declare(&n, Value::Undef);
        }
    }
}

fn collect_vars(s: &Stmt, out: &mut Vec<Rc<str>>) {
    match s {
        Stmt::Var(VarKind::Var, ds) => {
            for (p, _) in ds {
                p.names(out);
            }
        }
        Stmt::If(_, a, b) => {
            collect_vars(a, out);
            if let Some(b) = b {
                collect_vars(b, out);
            }
        }
        Stmt::For(i, _, _, b) => {
            if let Some(i) = i {
                collect_vars(i, out);
            }
            collect_vars(b, out);
        }
        Stmt::ForIn(h, _, b) | Stmt::ForOf(h, _, b) => {
            if let ForHead::Decl(VarKind::Var, p) = h {
                p.names(out);
            }
            collect_vars(b, out);
        }
        Stmt::While(_, b) | Stmt::DoWhile(b, _) | Stmt::Labeled(_, b) => collect_vars(b, out),
        Stmt::Block(b) => b.iter().for_each(|s| collect_vars(s, out)),
        Stmt::Try(b, c, f) => {
            b.iter().for_each(|s| collect_vars(s, out));
            if let Some((_, cb)) = c {
                cb.iter().for_each(|s| collect_vars(s, out));
            }
            if let Some(fb) = f {
                fb.iter().for_each(|s| collect_vars(s, out));
            }
        }
        Stmt::Switch(_, cases) => cases.iter().for_each(|(_, b)| b.iter().for_each(|s| collect_vars(s, out))),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> String {
        let mut it = Interp::new();
        it.eval(src, Value::Undef).map(|v| v.to_str()).unwrap_or_else(|e| format!("ERR {e}"))
    }

    #[test]
    fn things_within_things_without_end() {
        crate::util::deep::apart(|| {
            for src in ["(".repeat(100_000), "!".repeat(100_000), "if(1){".repeat(100_000), "[".repeat(100_000), "x=>".repeat(100_000)] {
                assert!(Interp::new().eval(&src, Value::Undef).is_err());
            }
            let calls = |open: &str, close: &str| format!("function f(){{{}f(){}}} var r = 'no'; try {{ f() }} catch (e) {{ r = e.name }} r", open.repeat(40), close.repeat(40));
            for src in [calls("if(1){", "}"), calls("1+(", ")")] {
                assert_eq!(Interp::new().eval(&src, Value::Undef).unwrap().to_str(), "RangeError");
            }
        });
    }

    #[test]
    fn objects_go_with_their_interpreter() {
        let mut it = Interp::new();
        it.eval("var a = {}; a.self = a; function F() { this.f = () => this } var b = new F(); (function () { var c = []; c.push(c) })();", Value::Undef).unwrap();
        let refs: Vec<_> = MADE.with_borrow(|m| m.objs.clone());
        let a = it.global_get("a");
        assert!(a.as_obj().is_some());
        drop(a);
        drop(it);
        assert_eq!(refs.iter().filter(|w| w.strong_count() > 0).count(), 0);
        // A chain that is long does not end the stack.
        let mut it = Interp::new();
        it.eval("var l = null; for (var i = 0; i < 200000; i++) l = { n: l };", Value::Undef).unwrap();
    }

    #[test]
    fn basics() {
        assert_eq!(run("1 + 2 * 3"), "7");
        assert_eq!(run("'a' + 1 + 2"), "a12");
        assert_eq!(run("var x = 0; for (var i = 0; i < 10; i++) { if (i == 5) continue; x += i; } x"), "40");
        assert_eq!(run("function f(n) { return n < 2 ? n : f(n-1) + f(n-2); } f(15)"), "610");
        assert_eq!(run("var o = {a: 1, b: [1,2,3]}; o.b.push(4); o.b.length + o.a"), "5");
        assert_eq!(run("(0.1 * 3).toFixed(2)"), "0.30");
        assert_eq!(run("'Hello World'.toUpperCase().split(' ').join('-')"), "HELLO-WORLD");
        assert_eq!(run("var r; try { throw 'x'; } catch (e) { r = e + '!'; } r"), "x!");
        assert_eq!(run("var s = 0; var a = [3,4]; for (var k in a) s += a[k]; s"), "7");
        assert_eq!(run("var r; switch (3) { case 1: r='a'; break; case 3: r='c'; break; } r"), "c");
        assert_eq!(run("var mk = function(a) { return function(b) { return a + b; }; }; mk(2)(3)"), "5");
        assert_eq!(run("parseInt('42px') + parseFloat('1.5e1x')"), "57");
        assert_eq!(run("typeof undefinedThing"), "undefined");
        assert_eq!(run("Math.max(1, 5, 3) - Math.floor(2.7)"), "3");
    }

    #[test]
    fn step_limit_stops_infinite_loops() {
        assert!(run("while (true) {}").starts_with("ERR"));
    }

    /// Runs `src` (with its jobs and timers), then evaluates `after`.
    fn run_then(src: &str, after: &str) -> String {
        let mut it = Interp::new();
        if let Err(e) = it.eval(src, Value::Undef) {
            return format!("ERR {e}");
        }
        it.eval(after, Value::Undef).map(|v| v.to_str()).unwrap_or_else(|e| format!("ERR {e}"))
    }

    #[test]
    fn es6_bindings_and_functions() {
        assert_eq!(run("let a = 1; { let a = 2; } a"), "1");
        assert!(run("const c = 1; c = 2;").starts_with("ERR"));
        assert_eq!(run("var fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); fs.map(f => f()).join()"), "0,1,2");
        assert_eq!(run("const add = (a, b = 10) => a + b; add(1) + add(1, 2)"), "14");
        assert_eq!(run("function f(...r) { return r.length; } f(1, 2, 3)"), "3");
        assert_eq!(run("Math.max(...[1, 9, 3], 4)"), "9");
        assert_eq!(run("var o = {f() { return (() => this.v)(); }, v: 7}; o.f()"), "7");
        assert_eq!(run("`a${1 + 1}b${'c'}`"), "a2bc");
        assert_eq!(run("function tag(s, ...v) { return s.raw.join('|') + v.join(); } tag`x${1}y\\n${2}`"), "x|y\\n|1,2");
        assert_eq!(run("var [a, , b = 5, ...c] = [1, 2, undefined, 4, 5]; a + b + c.join()"), "64,5");
        assert_eq!(run("var {x, y: {z = 3} = {}, ...rest} = {x: 1, p: 2, q: 3}; x + z + Object.keys(rest).join()"), "4p,q");
        assert_eq!(run("var a = 1, b = 2; [a, b] = [b, a]; a * 10 + b"), "21");
        assert_eq!(run("function f({a, b} = {a: 1, b: 2}) { return a + b; } f() + f({a: 5, b: 5})"), "13");
        assert_eq!(run("var k = 'z'; var o = {[k + 1]: 1, k, ['a']() { return 2; }}; o.z1 + o.k + o.a()"), "1z2");
        assert_eq!(run("var s = 0; outer: for (let i of [1, 2, 3]) { for (let j of [1, 2]) { if (j == 2) continue outer; if (i == 3) break outer; s += i; } } s"), "3");
        assert_eq!(run("0b101 + 0o17 + 1_000"), "1020");
        assert_eq!(run("2 ** 10"), "1024");
        assert_eq!(run("var o = {a: {b: null}}; String(o?.a?.b?.c) + (o.x?.y ?? 'd') + (o.f?.())"), "undefineddundefined");
        assert_eq!(run("var a = null; a ??= 3; var b = 0; b ||= 4; var c = 1; c &&= 5; a + b + c"), "12");
        assert_eq!(run("function F() { return new.target === F; } new F() instanceof F"), "true");
    }

    #[test]
    fn es6_classes_and_accessors() {
        assert_eq!(run("class A { constructor(x) { this.x = x; } get dbl() { return this.x * 2; } set dbl(v) { this.x = v / 2; } static make() { return new A(4); } } var a = A.make(); a.dbl = 10; a.x + a.dbl"), "15");
        assert_eq!(run("class A { f() { return 'A'; } } class B extends A { f() { return super.f() + 'B'; } } new B().f()"), "AB");
        assert_eq!(run("class A { constructor(n) { this.n = n; } } class B extends A { constructor() { super(5); this.m = 1; } } var b = new B(); b.n + b.m + ' ' + (b instanceof A)"), "6 true");
        assert_eq!(run("class C { x = 1; static y = 2; #p = 3; getP() { return this.#p; } } new C().x + C.y + new C().getP()"), "6");
        assert_eq!(run("class E extends Error { constructor(m) { super(m); this.name = 'E'; } } var e = new E('m'); (e instanceof Error) + String(e)"), "trueE: m");
        assert_eq!(run("class A extends Array {} var a = new A(); a.push(1, 2); a.length + ' ' + (a instanceof Array)"), "2 true");
        assert_eq!(run("var o = { get v() { return 42; } }; o.v"), "42");
        assert_eq!(run("var o = {}; Object.defineProperty(o, 'v', { get: function() { return 7; } }); o.v + Object.keys(o).length"), "7");
        assert_eq!(run("var o = { _v: 1, set v(x) { this._v = x * 3; } }; o.v = 2; o._v"), "6");
        assert!(run("class A { constructor() { this.x = 1; } } A()").starts_with("ERR"));
        assert_eq!(run("class A { static #c = 0; static inc() { return ++A.#c; } } A.inc(); A.inc()"), "2");
        assert_eq!(run("typeof class {}"), "function");
        assert_eq!(run("var o = {}; Object.defineProperty(o, 'k', {value: 1}); o.k = 2; delete o.k; o.k + JSON.stringify(o) + Object.getOwnPropertyNames(o)"), "1{}k");
        assert!(run("var o = {}; Object.defineProperty(o, 'k', {value: 1}); Object.defineProperty(o, 'k', {value: 2});").starts_with("ERR"));
        assert_eq!(run("var d = Object.getOwnPropertyDescriptor({a: 1}, 'a'); [d.value, d.writable, d.enumerable, d.configurable].join()"), "1,true,true,true");
        assert_eq!(run("var ks = []; for (var k in [1, 2]) ks.push(k); class C { m() {} } for (var k in new C()) ks.push(k); ks.join() + Object.keys(C.prototype).length"), "0,10");
        assert_eq!(run("function P() {} P.prototype.m = function() {}; var ks = []; for (var k in new P()) ks.push(k); ks.join()"), "m");
        assert_eq!(run("JSON.stringify({d: new Date(0), f() {}, s: Symbol(), u: undefined, n: [undefined, NaN], b: new Boolean(false), get g() { return 1; }})"), r#"{"d":"1970-01-01T00:00:00.000Z","n":[null,null],"b":false,"g":1}"#);
        assert_eq!(run("JSON.stringify({a: 1, b: 2, c: {a: 3}}, ['a', 'c'])"), r#"{"a":1,"c":{"a":3}}"#);
        assert_eq!(run("JSON.stringify({a: 1, b: 'x'}, (k, v) => typeof v === 'number' ? v * 2 : v)"), r#"{"a":2,"b":"x"}"#);
        assert_eq!(run("JSON.stringify({toJSON() { return 'T'; }}) + JSON.stringify([1, {a: 2}], null, 2).length"), "\"T\"27");
        assert!(run("var o = {}; o.self = o; JSON.stringify(o)").contains("circular"));
        assert_eq!(run("JSON.parse('{\"a\": [1, 2], \"b\": 3}', (k, v) => typeof v === 'number' ? v + 1 : v).a.join()"), "2,3");
        assert_eq!(run("try { JSON.parse('{x'); } catch (e) { e instanceof SyntaxError; }"), "undefined");
        assert_eq!(run("var r; try { JSON.parse('{x'); } catch (e) { r = e instanceof SyntaxError; } r"), "true");
    }

    #[test]
    fn es6_iteration_and_collections() {
        assert_eq!(run("var s = ''; for (const c of 'héllo') s += c.toUpperCase(); s"), "HÉLLO");
        assert_eq!(run("var m = new Map([[1, 'a'], ['1', 'b']]); m.set(NaN, 'n'); m.get(1) + m.get('1') + m.get(NaN) + m.size"), "abn3");
        assert_eq!(run("var s = new Set([1, 2, 2, 3]); s.delete(1); [...s].join() + s.has(3)"), "2,3true");
        assert_eq!(run("var out = []; for (const [k, v] of new Map([['x', 1], ['y', 2]])) out.push(k + v); out.join()"), "x1,y2");
        assert_eq!(run("var o = { *[Symbol.iterator]() { yield 1; yield 2; } }; [...o].join()"), "1,2");
        assert_eq!(run("function* g() { var x = yield 1; yield x * 2; } var it = g(); it.next(); it.next(21).value"), "42");
        assert_eq!(run("function* a() { yield 1; yield 2; return 'r'; } function* b() { var r = yield* a(); yield r; } [...b()].join()"), "1,2,r");
        assert_eq!(run("function* g() { try { yield 1; yield 2; } finally { log.push('fin'); } } var log = []; for (var v of g()) { log.push(v); break; } log.join()"), "1,fin");
        assert_eq!(run("function* g() { for (let i = 0; ; i++) { if (i > 2) return; yield i; } } Array.from(g(), x => x * 10).join()"), "0,10,20");
        assert_eq!(run("function* g() { while (true) { try { yield 1; } catch (e) { yield 'caught ' + e; } } } var it = g(); it.next(); it.throw('x').value"), "caught x");
        assert_eq!(run("var it = [1, 2][Symbol.iterator](); it.next().value + it.next().value + String(it.next().done)"), "3true");
        assert_eq!(run("Array.from({length: 3}, (_, i) => i * i).join()"), "0,1,4");
        assert_eq!(run("[1, [2, [3, [4]]]].flat(Infinity).join()"), "1,2,3,4");
        assert_eq!(run("Object.entries({a: 1, b: 2}).map(([k, v]) => k + v).join()"), "a1,b2");
        assert_eq!(run("var s1 = Symbol('d'); var o = {[s1]: 1}; typeof s1 + o[s1] + s1.description + Object.keys(o).length"), "symbol1d0");
        assert_eq!(run("Symbol.for('k') === Symbol.for('k')"), "true");
        assert_eq!(run("'abc'.padStart(5, '-') + 'x'.repeat(3) + 'abcabc'.replaceAll('b', '') + [1, 2, 3].includes(2)"), "--abcxxxacactrue");
        assert_eq!(run("[...'a1b22'.matchAll(/\\d+/g)].map(m => m[0] + '@' + m.index).join()"), "1@1,22@3");
        assert_eq!(run("var wm = new WeakMap(); var k = {}; wm.set(k, 5); wm.get(k) + ' ' + wm.has({})"), "5 false");
    }

    #[test]
    fn es6_promises_and_async() {
        assert_eq!(run_then("var log = []; Promise.resolve(1).then(v => log.push('a' + v)); log.push('sync');", "log.join()"), "sync,a1");
        assert_eq!(
            run_then("var log = []; async function f() { log.push(1); await null; log.push(3); return 'r'; } f().then(v => log.push(v)); log.push(2);", "log.join()"),
            "1,2,3,r"
        );
        assert_eq!(
            run_then("var log = []; async function f() { try { await Promise.reject(new Error('boom')); } catch (e) { log.push(e.message); } } f();", "log.join()"),
            "boom"
        );
        assert_eq!(
            run_then("var r; Promise.all([1, Promise.resolve(2), new Promise(res => setTimeout(() => res(3), 10))]).then(v => r = v.join());", "r"),
            "1,2,3"
        );
        assert_eq!(
            run_then("var log = []; setTimeout(() => log.push('t'), 0); Promise.resolve().then(() => log.push('m')); queueMicrotask(() => log.push('q'));", "log.join()"),
            "m,q,t"
        );
        assert_eq!(
            run_then("var log = []; var p1 = Promise.resolve().then(() => log.push('a1')).then(() => log.push('a2')); var p2 = Promise.resolve().then(() => log.push('b1')).then(() => log.push('b2'));", "log.join()"),
            "a1,b1,a2,b2"
        );
        assert_eq!(
            run_then("var out = []; async function* g() { yield 1; await null; yield 2; } (async () => { for await (const v of g()) out.push(v); out.push('done'); })();", "out.join()"),
            "1,2,done"
        );
        assert_eq!(
            run_then("var r; Promise.allSettled([Promise.reject(1), 2]).then(a => r = a.map(x => x.status).join());", "r"),
            "rejected,fulfilled"
        );
        assert_eq!(run_then("var r; Promise.race([new Promise(r => setTimeout(() => r('slow'), 50)), new Promise(r => setTimeout(() => r('fast'), 5))]).then(v => r = v);", "r"), "fast");
        assert_eq!(run_then("var r; (async () => { var s = 0; for (const x of [1, 2, 3]) s += await x; r = s; })();", "r"), "6");
        assert_eq!(run_then("var r = []; var p = Promise.reject('e').finally(() => r.push('f')).catch(e => r.push(e));", "r.join()"), "f,e");
        assert_eq!(
            run_then("var out = []; async function* g() { try { yield 1; yield 2; yield 3; } finally { out.push('fin'); } } (async () => { outer: for await (const v of g()) { if (v == 2) continue outer; if (v == 3) break; out.push(v); } out.push('done'); })();", "out.join()"),
            "1,fin,done"
        );
        assert_eq!(run_then("var out = []; (async () => { let x; for await (x of [Promise.resolve('a'), 'b']) out.push(x); })();", "out.join()"), "a,b");
    }

    #[test]
    fn es2020_bigint_and_misc() {
        assert_eq!(run("typeof 1n + ' ' + (2n ** 64n) + ' ' + (-7n / 2n) + ' ' + (-7n % 2n) + ' ' + 0x1fn + ' ' + (1n << 70n)"), "bigint 18446744073709551616 -3 -1 31 1180591620717411303424");
        assert_eq!(run("(1n == 1) + ' ' + (1n === 1) + ' ' + (2n > 1) + ' ' + (1n < 1.5) + ' ' + ('10' == 10n) + ' ' + (0n ? 'y' : 'n')"), "true false true true true n");
        assert!(run("1n + 1").contains("TypeError"));
        assert_eq!(run("BigInt(42) + ' ' + BigInt('0xff') + ' ' + BigInt.asUintN(8, -1n) + ' ' + BigInt.asIntN(8, 255n) + ' ' + (255n).toString(16) + ' ' + Number(2n ** 64n)"), "42 255 255 -1 ff 18446744073709552000");
        assert!(run("BigInt(1.5)").contains("RangeError"));
        assert_eq!(run("var x = 5n; x++; x += 2n; String(x) + ' ' + (-x) + ' ' + (~x) + ' ' + (x & 3n) + ' ' + (-x >> 1n)"), "8 -8 -9 0 -4");
        assert_eq!(run("new Map([[1n, 'a']]).get(1n) + ' ' + [1n, 2n].includes(2n) + ' ' + `${10n}`"), "a true 10");
        assert!(run("JSON.stringify({a: 1n})").contains("TypeError"));
        assert_eq!(run("0xffffffffffffffffff + ' ' + 2 ** 64"), "4.722366482869645e+21 18446744073709552000");
        assert_eq!(run("function t(s) { return s; } var a = []; for (var i = 0; i < 2; i++) a.push(t`x`); a[0] === a[1]"), "true");
        assert_eq!(run("class A { #x = 1; static has(o) { return #x in o; } } A.has(new A()) + ' ' + A.has({}) + JSON.stringify(new A())"), "true false{}");
        assert!(run("class A { #x = 1; static get(o) { return o.#x; } } A.get({})").contains("TypeError"));
        assert_eq!(run("(new TypeError('x') instanceof TypeError) + ' ' + (TypeError('y') instanceof Error) + ' ' + Object.keys(new Error('z')).length + ' ' + new Error('x', { cause: 'y' }).cause"), "true true 0 y");
        assert_eq!(run("new AggregateError([1, 2], 'agg').errors.length"), "2");
        assert_eq!(run("function f() { return Array.prototype.slice.call(arguments, 1).join(); } f(1, 2, 3) + Array.prototype.map.call('ab', c => c + c).join()"), "2,3aa,bb");
        assert_eq!(run("var o = {length: 2, 0: 'a', 1: 'b'}; Array.prototype.push.call(o, 'c'); o.length + o[2]"), "3c");
        assert_eq!(run("[3,1,2].toSorted().join() + ' ' + [1,2,3].with(1, 9).join() + ' ' + [1,2,3].toSpliced(1, 1).join()"), "1,2,3 1,9,3 1,3");
        assert_eq!(run("var {x, y: {z = 3} = {}, ...rest} = {x: 1, p: 2, q: 3}; x + z + Object.keys(rest).join()"), "4p,q");
        assert_eq!(run("var m = /(?<y>\\d{4})-(?<m>\\d{2})/d.exec('on 2026-12'); m.groups.y + '/' + m.groups.m + ' ' + m.indices[1].join() + ' ' + m.indices.groups.m.join()"), "2026/12 3,7 8,10");
        assert_eq!(run("'2026-12'.replace(/(?<y>\\d+)-(?<m>\\d+)/, '$<m>/$<y>') + ' ' + 'a-b'.replace(/(?<x>\\w)/g, (...a) => a[a.length - 1].x.toUpperCase())"), "12/2026 A-B");
        assert_eq!(run("var r = /a/y; r.lastIndex = 1; r.test('ba') + ' ' + r.lastIndex + ' ' + /a/y.test('ba') + ' ' + /a.b/s.test('a\\nb') + ' ' + /\\p{L}+/u.exec('12héllo')[0]"), "true 2 false true héllo");
    }
}
