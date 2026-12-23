//! Trees as code for the machine: variables have places, not names.

use super::parse::{Bin, Block, Class, Ctor, Decl, Ex, Func, Head, How, Kind, Log, Name, Pat, Prop, St, Un, What, Wrong};
use super::value::{key, Key, Str, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// What the machine does. The top of the stack is on the right: `[a b]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Nop,
    Const(u32),
    Int(i32),
    Undef,
    Null,
    True,
    False,
    Hole,
    Pop,
    Pop2,
    Dup,
    /// `[a b]` to `[a b a b]`
    Dup2,
    Swap,
    // Variables of the function, by place; `Chk` when it may not be there
    // yet. Those with `Cell` are shared with functions within.
    Load(u16),
    LoadChk(u16),
    Store(u16),
    StoreChk(u16),
    /// A variable comes to be: without a value (true), or undefined.
    Enter(u16, bool),
    /// Another variable with the same value: for the next turn of a loop.
    Again(u16),
    CellLoad(u16),
    CellLoadChk(u16),
    CellStore(u16),
    CellStoreChk(u16),
    CellNew(u16, bool),
    CellAgain(u16),
    /// Those of functions around this one.
    UpLoad(u16),
    UpLoadChk(u16),
    UpStore(u16),
    UpStoreChk(u16),
    GlobLoad(Key),
    GlobSoft(Key),
    GlobStore(Key, bool),
    /// Declares: `var`, `let` or `const` of a script.
    GlobVar(Key),
    GlobLet(Key, bool),
    GlobInit(Key),
    ConstSet(Key),
    WithGet(Key, u16),
    WithSet(Key, u16),
    /// Goes on where the next operation says when the last `With…` did it.
    WithJump(u32),
    Field(Key),
    /// `[o]` to `[o v]`
    FieldKeep(Key),
    LoadField(u16, Key),
    SetField(Key),
    SetFieldPop(Key),
    Elem,
    ElemKeep,
    SetElem,
    SetElemPop,
    Priv(Key),
    PrivKeep(Key),
    SetPriv(Key),
    HasPriv(Key),
    DelField(Key),
    DelElem,
    /// `[this home k]` to `[v]`
    SuperGet,
    /// `[this home k v]` to `[v]`
    SuperSet,
    /// `[this f a…]` to `[v]`
    Call(u16),
    /// `[this f list]`
    CallList,
    New(u16),
    NewList,
    /// `[f target list]` to `[this]`
    SuperCall,
    /// `[this f]` to `[]`: the fields of a class.
    Fields,
    Bin(Bin),
    /// A number is added to one that is counted.
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Inc,
    Dec,
    Numeric,
    ToKey,
    Template(u16),
    Jump(u32),
    JumpF(u32),
    JumpT(u32),
    /// Jumps and keeps the value, or takes it away and goes on.
    KeepF(u32),
    KeepT(u32),
    KeepThere(u32),
    /// Jumps when it is not undefined; takes it away when it is.
    KeepSet(u32),
    /// Jumps with undefined in the place of 1 or 2 values when the last is
    /// nothing.
    Short(u32),
    Short2(u32),
    /// Compares and jumps when that is not so.
    Unless(Bin, u32),
    Array(u16),
    Push,
    PushHole,
    PushAll,
    Object,
    /// `[o v]` to `[o]`
    Put(Key),
    /// `[o k v]` to `[o]`
    PutElem,
    /// `[o k f]` to `[o]`; reads (true) or writes
    PutPair(bool),
    PutAll,
    PutProto,
    /// `[o k…]` to `[rest]`
    Rest(u16),
    Fn(u32),
    /// With the object that lies so deep as its home.
    FnAt(u32, u16),
    /// `[parent]` to `[class proto]`
    Class(u32, bool),
    /// `[class proto k f]` to `[class proto]`; 0 method, 1 reads, 2 writes
    Member(bool, u8),
    /// A field of what the class makes, or of itself.
    MemberField,
    StaticField,
    StaticBlock,
    Regex(u32),
    Tagged(u32),
    Throw,
    /// What a `finally` passes on.
    Rethrow,
    Return,
    /// `[v]` to `[it next]`
    Iter,
    IterAsync,
    IterKeys,
    /// `[it next]` to `[it next v]`, or jumps
    Next(u32),
    /// `[it next]` to `[it next promise]`
    NextAsync,
    /// `[it next r]` to `[it next v]`, or `[it next]` and jumps
    NextDone(u32),
    /// `[it next]` to `[it next v]`; undefined at the end
    Take,
    TakeAll,
    IterClose,
    /// `[it next e]`: closes, and throws it again.
    IterAbort,
    Yield,
    YieldAll,
    Await,
    /// Nothing can be taken apart.
    NeedObject,
    Import,
    Meta,
}

pub struct Handler {
    pub from: u32,
    pub to: u32,
    pub target: u32,
    pub depth: u16,
    /// Also when a generator is told to end.
    pub always: bool,
    level: u32,
    /// Where the guard began: the stack is as it was there.
    start: u32,
}

/// A shared text of a script, for messages.
pub struct Source {
    pub name: Str,
    pub text: Str,
}

#[derive(Default)]
pub struct Code {
    pub name: Option<Key>,
    pub ops: Vec<Op>,
    pub consts: Vec<Value>,
    pub codes: Vec<Rc<Code>>,
    pub regexes: Vec<(Str, Str)>,
    pub handlers: Vec<Handler>,
    /// From which operation on a place in the source counts.
    pub places: Vec<(u32, u32)>,
    pub source: Option<Rc<Source>>,
    pub from: usize,
    pub to: usize,
    /// How many arguments it wants, and how many have places of their own.
    pub length: u16,
    pub params: u16,
    pub locals: u16,
    /// How many values lie on the stack at most.
    pub deep: u16,
    /// What it takes from around it: a place there (true), or something
    /// that is shared already.
    pub ups: Vec<(bool, u16)>,
    /// Places that are shared from the beginning.
    pub wrap: Vec<u16>,
    pub this_at: Option<u16>,
    pub args_at: Option<u16>,
    pub rest_at: Option<(u16, u16)>,
    pub self_at: Option<u16>,
    pub home_at: Option<u16>,
    pub target_at: Option<u16>,
    /// Where a script keeps the value of its last expression.
    pub value_at: Option<u16>,
    pub arrow: bool,
    pub method: bool,
    pub is_async: bool,
    pub generator: bool,
    pub strict: bool,
    pub class: Option<Ctor>,
    /// Of a module: the names of `ups`; what it asks for and gives.
    pub names: Vec<Key>,
    /// How many of them are of `var`.
    pub plain: usize,
    pub module: Option<Links>,
}

/// What a module takes from others and gives.
#[derive(Default)]
pub struct Links {
    /// From where, the name there (none for all), the name here.
    pub imports: Vec<(Str, Option<Key>, Key)>,
    /// The name here, and outside.
    pub exports: Vec<(Key, Key)>,
    pub from: Vec<(Str, Option<Key>, Option<Key>)>,
    pub asks: Vec<Str>,
}

#[derive(Clone, Copy)]
struct Var {
    slot: u16,
    decl: Decl,
    ready: bool,
}

#[derive(Default)]
struct Scope {
    vars: Vec<(Key, Var)>,
    with: Option<Key>,
}

struct Up {
    key: Key,
    local: bool,
    index: u16,
    decl: Decl,
    check: bool,
}

struct Guard {
    start: u32,
    from: u32,
    ranges: Vec<(u32, u32)>,
}

enum Ctl {
    Loop { labels: Vec<Key>, breaks: Vec<usize>, nexts: Vec<usize> },
    /// Something with a label, or a `switch`.
    Block { labels: Vec<Key>, plain: bool, breaks: Vec<usize> },
    Iter { close: bool, guard: Option<Guard> },
    Finally { block: Rc<Block>, guard: Guard },
    Catch { guard: Guard },
}

#[derive(Default)]
struct Fun {
    code: Code,
    scopes: Vec<Scope>,
    ups: Vec<Up>,
    shared: Vec<bool>,
    ctl: Vec<Ctl>,
    labels: Vec<Key>,
    /// Where a chain ends that is given up.
    shorts: Vec<Vec<usize>>,
    level: u32,
    numbers: HashMap<u64, u32>,
}

enum Ref {
    Local(Var),
    Up(usize),
    Global,
}

pub struct Compiler {
    funs: Vec<Fun>,
    source: Rc<Source>,
    /// The names with `#` of the classes around.
    privates: Vec<Vec<(Key, Key)>>,
    value: bool,
}

type R<T> = Result<T, Wrong>;

/// The code of a script. With `value`, it returns what its last expression
/// gave.
pub fn script(f: &Func, source: Rc<Source>, value: bool) -> R<Rc<Code>> {
    let mut c = Compiler { funs: vec![Fun::default()], source, privates: Vec::new(), value };
    let u = c.fun();
    (u.code.strict, u.code.to) = (f.strict, f.to);
    u.scopes.push(Scope::default());
    if value {
        let s = c.slot();
        c.fun().code.value_at = Some(s);
    }
    f.vars.iter().for_each(|k| c.op(Op::GlobVar(*k)));
    for (k, d) in &f.decls {
        match d {
            Decl::Func => c.op(Op::GlobVar(*k)),
            d => c.op(Op::GlobLet(*k, *d == Decl::Const)),
        }
    }
    c.hoist(&f.body, true)?;
    c.body(&f.body)?;
    match c.fun().code.value_at {
        Some(s) => c.op(Op::Load(s)),
        None => c.op(Op::Undef),
    }
    c.op(Op::Return);
    c.close()
}

/// The code of a module: what is declared at its top is shared from the
/// beginning, so that others can take it.
pub fn module(f: &Func, source: Rc<Source>) -> R<Rc<Code>> {
    let mut c = Compiler { funs: vec![Fun::default()], source, privates: Vec::new(), value: false };
    let u = c.fun();
    (u.code.strict, u.code.is_async, u.code.to) = (true, true, f.to);
    u.scopes.push(Scope::default());
    let mut links = Links::default();
    let mut names: Vec<(Key, Decl)> = f.vars.iter().map(|k| (*k, Decl::Var)).chain(f.decls.iter().copied()).collect();
    let default = Key::symbol("default");
    for s in &f.body {
        match &s.kind {
            Kind::Import(from, l) => {
                links.asks.push(from.clone());
                links.imports.extend(l.iter().map(|(a, b)| (from.clone(), *a, *b)));
            }
            Kind::ExportFrom(from, l) => {
                links.asks.push(from.clone());
                links.from.extend(l.iter().map(|(a, b)| (from.clone(), *a, *b)));
            }
            Kind::Export(l) => links.exports.extend(l),
            Kind::ExportDefault(e) => {
                let here = match e {
                    Ex::Assign(_, p, _) => if let Pat::Id(k) = &**p { *k } else { default },
                    _ => {
                        names.push((default, Decl::Let));
                        default
                    }
                };
                links.exports.push((here, key::DEFAULT));
            }
            Kind::Block(b) if b.decls.first().is_some_and(|d| d.0 == key::EMPTY) => {
                for s in &b.body {
                    if let Kind::Export(l) = &s.kind {
                        links.exports.extend(l);
                    }
                }
            }
            _ => {}
        }
    }
    for (i, (k, d)) in names.iter().enumerate() {
        c.fun().ups.push(Up { key: *k, local: false, index: i as u16, decl: *d, check: !matches!(d, Decl::Var | Decl::Func) });
        c.fun().code.names.push(*k);
    }
    c.fun().code.module = Some(links);
    c.fun().code.plain = f.vars.len();
    c.hoist(&f.body, false)?;
    for s in &f.body {
        if let Kind::ExportDefault(e) = &s.kind {
            c.at(s);
            if matches!(e, Ex::Assign(..)) {
                if let Ex::Assign(_, p, v) = e {
                    if let Pat::Id(k) = &**p {
                        c.named(v, Some(*k))?;
                        c.init(*k);
                    }
                }
            } else {
                c.named(e, Some(key::DEFAULT))?;
                c.init(default);
            }
            continue;
        }
        c.statement(s)?;
    }
    c.op(Op::Undef);
    c.op(Op::Return);
    c.close()
}

/// A function that stands alone, as `new Function` makes them.
pub fn alone(f: &Func, source: Rc<Source>) -> R<Rc<Code>> {
    let mut c = Compiler { funs: Vec::new(), source, privates: Vec::new(), value: false };
    c.function(f, f.name)
}

impl Compiler {
    fn fun(&mut self) -> &mut Fun {
        self.funs.last_mut().expect("there is a function")
    }

    fn fail<T>(&self, why: &str) -> R<T> {
        let u = &self.funs[self.funs.len() - 1];
        let at = u.code.places.last().map_or(0, |p| p.1);
        Err(Wrong(why.into(), super::parse::line_of(self.source.text.as_bytes(), at as usize)))
    }

    fn pc(&mut self) -> usize {
        self.fun().code.ops.len()
    }

    fn op(&mut self, o: Op) {
        self.fun().code.ops.push(o);
    }

    /// Adds a jump whose target comes later.
    fn jump(&mut self, o: fn(u32) -> Op) -> usize {
        self.op(o(0));
        self.pc() - 1
    }

    fn land(&mut self, at: usize) {
        let to = self.pc() as u32;
        self.aim(at, to);
    }

    fn aim(&mut self, at: usize, to: u32) {
        use Op::*;
        match &mut self.fun().code.ops[at] {
            Jump(t) | JumpF(t) | JumpT(t) | KeepF(t) | KeepT(t) | KeepThere(t) | KeepSet(t) | Short(t) | Short2(t) | Unless(_, t) | Next(t) | NextDone(t) | WithJump(t) => *t = to,
            _ => {}
        }
    }

    fn constant(&mut self, v: Value) {
        let u = self.fun();
        if let Value::Num(n) = v {
            if n as i32 as f64 == n && !(n == 0.0 && n.is_sign_negative()) {
                return self.op(Op::Int(n as i32));
            }
            let next = u.code.consts.len() as u32;
            let i = *u.numbers.entry(n.to_bits()).or_insert(next);
            if i == next {
                u.code.consts.push(v);
            }
            return self.op(Op::Const(i));
        }
        u.code.consts.push(v);
        let i = u.code.consts.len() as u32 - 1;
        self.op(Op::Const(i));
    }

    fn at(&mut self, s: &St) {
        let pc = self.pc() as u32;
        self.fun().code.places.push((pc, s.at));
    }

    // -- Variables

    fn slot(&mut self) -> u16 {
        let u = self.fun();
        u.shared.push(false);
        u.code.locals += 1;
        u.code.locals - 1
    }

    fn declare(&mut self, k: Key, decl: Decl) -> u16 {
        let slot = self.slot();
        let ready = matches!(decl, Decl::Var | Decl::Func);
        if let Some(s) = self.fun().scopes.last_mut() {
            s.vars.push((k, Var { slot, decl, ready }));
        }
        slot
    }

    fn find(&mut self, at: usize, k: Key, withs: &mut Vec<Key>) -> Ref {
        for s in self.funs[at].scopes.iter().rev() {
            if let Some(v) = s.vars.iter().rev().find(|v| v.0 == k) {
                return Ref::Local(v.1);
            }
            withs.extend(s.with);
        }
        if let Some(i) = self.funs[at].ups.iter().position(|u| u.key == k) {
            return Ref::Up(i);
        }
        if at == 0 {
            return Ref::Global;
        }
        let up = match self.find(at - 1, k, withs) {
            Ref::Global => return Ref::Global,
            Ref::Local(v) => {
                self.funs[at - 1].shared[v.slot as usize] = true;
                Up { key: k, local: true, index: v.slot, decl: v.decl, check: !v.ready }
            }
            Ref::Up(i) => {
                let u = &self.funs[at - 1].ups[i];
                Up { key: k, local: false, index: i as u16, decl: u.decl, check: u.check }
            }
        };
        self.funs[at].ups.push(up);
        Ref::Up(self.funs[at].ups.len() - 1)
    }

    fn resolve(&mut self, k: Key) -> (Ref, Vec<Key>) {
        let mut withs = Vec::new();
        let at = self.funs.len() - 1;
        let r = self.find(at, k, &mut withs);
        (r, withs)
    }

    fn load(&mut self, k: Key) {
        self.load_soft(k, false);
    }

    fn load_soft(&mut self, k: Key, soft: bool) {
        let (r, withs) = self.resolve(k);
        let mut ends = Vec::new();
        for w in withs {
            // In a place of its own, so that it is one operation.
            self.load_with(w);
            let t = self.slot();
            self.op(Op::Store(t));
            self.op(Op::WithGet(k, t));
            ends.push(self.jump(Op::WithJump));
        }
        let o = match r {
            Ref::Local(v) if v.ready => Op::Load(v.slot),
            Ref::Local(v) => Op::LoadChk(v.slot),
            Ref::Up(i) if self.fun().ups[i].check => Op::UpLoadChk(i as u16),
            Ref::Up(i) => Op::UpLoad(i as u16),
            Ref::Global if k == key::UNDEFINED => Op::Undef,
            Ref::Global if soft => Op::GlobSoft(k),
            Ref::Global => Op::GlobLoad(k),
        };
        self.op(o);
        ends.into_iter().for_each(|e| self.land(e));
    }

    /// The object of a `with`.
    fn load_with(&mut self, w: Key) {
        let o = match self.resolve(w).0 {
            Ref::Local(v) => Op::Load(v.slot),
            Ref::Up(i) => Op::UpLoad(i as u16),
            Ref::Global => Op::Undef,
        };
        self.op(o);
    }

    /// Gives a variable the value on the stack.
    fn store(&mut self, k: Key) {
        let (r, withs) = self.resolve(k);
        let mut ends = Vec::new();
        for w in withs {
            self.load_with(w);
            let t = self.slot();
            self.op(Op::Store(t));
            self.op(Op::WithSet(k, t));
            ends.push(self.jump(Op::WithJump));
        }
        let strict = self.fun().code.strict;
        let o = match r {
            Ref::Local(Var { decl: Decl::Const, .. }) => Op::ConstSet(k),
            Ref::Up(i) if self.fun().ups[i].decl == Decl::Const => Op::ConstSet(k),
            Ref::Local(v) if v.ready => Op::Store(v.slot),
            Ref::Local(v) => Op::StoreChk(v.slot),
            Ref::Up(i) if self.fun().ups[i].check => Op::UpStoreChk(i as u16),
            Ref::Up(i) => Op::UpStore(i as u16),
            Ref::Global => Op::GlobStore(k, strict),
        };
        self.op(o);
        if matches!(self.fun().code.ops.last(), Some(Op::ConstSet(_))) {
            self.op(Op::Pop);
        }
        ends.into_iter().for_each(|e| self.land(e));
    }

    /// The first value of a variable.
    fn init(&mut self, k: Key) {
        for s in self.fun().scopes.iter_mut().rev() {
            if let Some(v) = s.vars.iter_mut().rev().find(|v| v.0 == k) {
                v.1.ready = true;
                let slot = v.1.slot;
                return self.op(Op::Store(slot));
            }
        }
        match self.fun().ups.iter().position(|u| u.key == k) {
            Some(i) if self.funs.len() == 1 => self.op(Op::UpStore(i as u16)),
            _ if self.funs.len() == 1 => self.op(Op::GlobInit(k)),
            _ => self.store(k),
        }
    }

    /// Declares the names of a block, whose variables come to be here.
    fn scope(&mut self, decls: &[(Key, Decl)]) {
        self.fun().scopes.push(Scope::default());
        for (k, d) in decls {
            let s = self.declare(*k, *d);
            self.op(Op::Enter(s, !matches!(d, Decl::Var | Decl::Func)));
        }
    }

    /// Functions are there from the beginning of a block.
    fn hoist(&mut self, body: &[St], top: bool) -> R<()> {
        for s in body {
            match &s.kind {
                Kind::Func(f) => {
                    let Some(n) = f.name else { continue };
                    self.at(s);
                    self.closure(f, Some(n), None)?;
                    // In old scripts those of blocks are there after them.
                    let outer = !top && !f.strict && !f.is_async && !f.generator;
                    if outer && self.fun().code.module.is_none() {
                        let here = self.fun().scopes.last().is_some_and(|s| s.vars.iter().any(|v| v.0 == n));
                        if here && self.fun().scopes.len() > 1 {
                            self.op(Op::Dup);
                            self.init(n);
                            let own = self.fun().scopes.pop();
                            let (r, _) = self.resolve(n);
                            match r {
                                Ref::Local(Var { decl: Decl::Var | Decl::Func, .. }) | Ref::Global | Ref::Up(_) => self.store(n),
                                _ => self.op(Op::Pop),
                            }
                            self.fun().scopes.extend(own);
                            continue;
                        }
                    }
                    if self.funs.len() == 1 && self.fun().scopes.len() == 1 && self.fun().code.module.is_none() { self.op(Op::GlobStore(n, false)) } else { self.init(n) }
                }
                Kind::Block(b) if b.decls.first().is_some_and(|d| d.0 == key::EMPTY) => self.hoist(&b.body, top)?,
                Kind::Label(_, s) if matches!(s.kind, Kind::Func(_)) => self.hoist(std::slice::from_ref(s), top)?,
                _ => {}
            }
        }
        Ok(())
    }

    // -- Functions

    fn close(&mut self) -> R<Rc<Code>> {
        let mut u = self.funs.pop().expect("there is a function");
        let shared = |s: u16| u.shared[s as usize];
        for o in &mut u.code.ops {
            *o = match *o {
                Op::Load(s) if shared(s) => Op::CellLoad(s),
                Op::LoadChk(s) if shared(s) => Op::CellLoadChk(s),
                Op::Store(s) if shared(s) => Op::CellStore(s),
                Op::StoreChk(s) if shared(s) => Op::CellStoreChk(s),
                Op::Enter(s, h) if shared(s) => Op::CellNew(s, h),
                Op::Again(s) => if shared(s) { Op::CellAgain(s) } else { Op::Nop },
                o => o,
            };
        }
        let entered: Vec<u16> = u.code.ops.iter().filter_map(|o| if let Op::CellNew(s, _) = o { Some(*s) } else { None }).collect();
        u.code.wrap = (0..u.code.locals).filter(|s| u.shared[*s as usize] && !entered.contains(s)).collect();
        if u.code.module.is_none() {
            u.code.ups = u.ups.iter().map(|x| (x.local, x.index)).collect();
        }
        u.code.handlers.sort_by_key(|h| std::cmp::Reverse(h.level));
        squeeze(&mut u.code);
        measure(&mut u.code);
        u.code.source = Some(self.source.clone());
        Ok(Rc::new(u.code))
    }

    fn function(&mut self, f: &Func, name: Option<Key>) -> R<Rc<Code>> {
        let mut u = Fun::default();
        u.code = Code { name, arrow: f.arrow, method: f.method, is_async: f.is_async, generator: f.generator, strict: f.strict, class: f.class, from: f.from, to: f.to, ..Code::default() };
        u.scopes.push(Scope::default());
        self.funs.push(u);
        let simple = f.params.iter().all(|p| p.1.is_none() && matches!(p.0, Pat::Id(_)));
        self.fun().code.length = f.params.iter().take_while(|p| p.1.is_none()).count() as u16;
        self.fun().code.params = f.params.len() as u16;
        let mut taken = Vec::new();
        for (q, _) in &f.params {
            match q {
                Pat::Id(k) if simple => {
                    self.declare(*k, Decl::Var);
                }
                _ => {
                    self.slot();
                    q.names(&mut taken);
                }
            }
        }
        if let Some(q) = &f.rest {
            q.names(&mut taken);
        }
        let own = f.own_name.then_some(f.name).flatten();
        if !f.arrow {
            // What a function knows of its call; places are only taken when
            // somebody asks.
            let mine = Self::uses(f);
            if mine.this {
                let s = self.declare(key::THIS, if f.class == Some(Ctor::Derived) { Decl::Let } else { Decl::Var });
                self.fun().code.this_at = Some(s);
            }
            if mine.args && !taken.contains(&key::ARGUMENTS) && !f.params.iter().any(|p| matches!(p.0, Pat::Id(key::ARGUMENTS))) {
                let s = self.declare(key::ARGUMENTS, Decl::Var);
                self.fun().code.args_at = Some(s);
            }
            if mine.home {
                let s = self.declare(key::HOME, Decl::Var);
                self.fun().code.home_at = Some(s);
            }
            if mine.target {
                let s = self.declare(key::NEW_TARGET, Decl::Var);
                self.fun().code.target_at = Some(s);
            }
            if mine.itself {
                let s = self.declare(key::FN, Decl::Var);
                self.fun().code.self_at = Some(s);
            }
        }
        if let Some(n) = own.filter(|n| !taken.contains(n) && !f.vars.contains(n) && !f.decls.iter().any(|d| d.0 == *n) && !f.params.iter().any(|p| matches!(p.0, Pat::Id(k) if k == *n))) {
            let s = match self.fun().code.self_at {
                Some(s) => {
                    if let Some(l) = self.fun().scopes.last_mut() {
                        l.vars.push((n, Var { slot: s, decl: Decl::Var, ready: true }));
                    }
                    s
                }
                None => self.declare(n, Decl::Var),
            };
            self.fun().code.self_at = Some(s);
        }
        for k in &taken {
            self.declare(*k, Decl::Var);
        }
        if !simple {
            for (i, (q, d)) in f.params.iter().enumerate() {
                self.op(Op::Load(i as u16));
                if let Some(d) = d {
                    self.or_else(d, q)?;
                }
                self.pattern(q, true)?;
            }
        }
        if let Some(q) = &f.rest {
            let s = self.slot();
            self.fun().code.rest_at = Some((s, f.params.len() as u16));
            self.op(Op::Load(s));
            self.pattern(q, true)?;
        }
        for k in &f.vars {
            let here = self.fun().scopes[0].vars.iter().any(|v| v.0 == *k && (v.0 != key::THIS));
            if !here {
                self.declare(*k, Decl::Var);
            }
        }
        for (k, d) in &f.decls {
            let here = self.fun().scopes[0].vars.iter().any(|v| v.0 == *k);
            if *d == Decl::Func && here {
                continue;
            }
            let s = self.declare(*k, *d);
            if *d != Decl::Func {
                self.op(Op::Enter(s, true));
            }
        }
        self.hoist(&f.body, true)?;
        self.body(&f.body)?;
        if f.class == Some(Ctor::Derived) {
            self.load(key::THIS);
        } else {
            self.op(Op::Undef);
        }
        self.op(Op::Return);
        self.close()
    }

    /// What of its call a function, or an arrow function in it, asks for.
    fn uses(f: &Func) -> Uses {
        let mut u = Uses::default();
        u.function(f);
        if f.class == Some(Ctor::Derived) {
            (u.this, u.itself, u.target) = (true, true, true);
        }
        u
    }

    fn closure(&mut self, f: &Func, name: Option<Key>, back: Option<u16>) -> R<()> {
        let c = self.function(f, f.name.or(name))?;
        let u = self.fun();
        u.code.codes.push(c);
        let i = u.code.codes.len() as u32 - 1;
        self.op(match back {
            Some(b) => Op::FnAt(i, b),
            None => Op::Fn(i),
        });
        Ok(())
    }

    // -- Statements

    fn body(&mut self, l: &[St]) -> R<()> {
        l.iter().try_for_each(|s| self.statement(s))
    }

    fn block(&mut self, b: &Block) -> R<()> {
        if b.decls.first().is_some_and(|d| d.0 == key::EMPTY) || b.decls.is_empty() {
            return self.body(&b.body);
        }
        self.scope(&b.decls);
        self.hoist(&b.body, false)?;
        self.body(&b.body)?;
        self.fun().scopes.pop();
        Ok(())
    }

    fn guard(&mut self) -> Guard {
        let from = self.pc() as u32;
        Guard { start: from, from, ranges: Vec::new() }
    }

    /// Where what goes wrong under a guard is dealt with: here.
    fn handle(&mut self, g: Guard, end: usize, always: bool) {
        let target = self.pc() as u32;
        let u = self.fun();
        u.level += 1;
        // Those within were closed before, and come first.
        let level = u32::MAX - u.level;
        for (from, to) in g.ranges.into_iter().chain([(g.from, end as u32)]).filter(|r| r.0 < r.1) {
            u.code.handlers.push(Handler { from, to, target, start: g.start, depth: 0, always, level });
        }
    }

    /// Leaves all that is open from there on: loops, and what has to be
    /// done in any case.
    fn leave(&mut self, level: usize) -> R<()> {
        let mut i = self.fun().ctl.len();
        while i > level {
            i -= 1;
            let pc = self.pc() as u32;
            let u = self.fun();
            let mut then = None;
            match &mut u.ctl[i] {
                Ctl::Iter { close, guard } => {
                    if let Some(g) = guard {
                        g.ranges.push((g.from, pc));
                    }
                    then = Some(if *close { Err(Op::IterClose) } else { Err(Op::Pop2) });
                }
                Ctl::Finally { block, guard } => {
                    guard.ranges.push((guard.from, pc));
                    then = Some(Ok(block.clone()));
                }
                Ctl::Catch { guard } => guard.ranges.push((guard.from, pc)),
                _ => {}
            }
            match then {
                Some(Err(o)) => self.op(o),
                Some(Ok(b)) => {
                    let rest = self.fun().ctl.split_off(i);
                    self.block(&b)?;
                    self.fun().ctl.extend(rest);
                }
                None => {}
            }
        }
        Ok(())
    }

    /// After a jump away, what is open is guarded again.
    fn stay(&mut self, level: usize) {
        let pc = self.pc() as u32;
        for c in &mut self.fun().ctl[level..] {
            match c {
                Ctl::Iter { guard: Some(g), .. } | Ctl::Finally { guard: g, .. } | Ctl::Catch { guard: g } => g.from = pc,
                _ => {}
            }
        }
    }

    fn statement(&mut self, s: &St) -> R<()> {
        self.at(s);
        let labels = std::mem::take(&mut self.fun().labels);
        match &s.kind {
            Kind::Empty | Kind::Func(_) | Kind::Import(..) | Kind::Export(_) | Kind::ExportFrom(..) | Kind::ExportDefault(_) => {}
            Kind::Var(d, l) => {
                for (q, e) in l {
                    match e {
                        Some(e) => {
                            let name = if let Pat::Id(k) = q { Some(*k) } else { None };
                            self.named(e, name)?;
                        }
                        None if *d == Decl::Var => continue,
                        None => self.op(Op::Undef),
                    }
                    self.pattern(q, *d != Decl::Var)?;
                }
            }
            Kind::Class(c) => {
                self.class(c, c.name)?;
                match c.name {
                    Some(n) => self.init(n),
                    None => self.op(Op::Pop),
                }
            }
            Kind::Ex(e) => {
                let keep = self.fun().code.value_at.filter(|_| self.value);
                match keep {
                    Some(s) => {
                        self.ex(e)?;
                        self.op(Op::Store(s));
                    }
                    None => self.drop_ex(e)?,
                }
            }
            Kind::If(c, a, b) => {
                let no = self.unless(c)?;
                self.statement(a)?;
                match b {
                    Some(b) => {
                        let end = self.jump(Op::Jump);
                        no.into_iter().for_each(|n| self.land(n));
                        self.statement(b)?;
                        self.land(end);
                    }
                    None => no.into_iter().for_each(|n| self.land(n)),
                }
            }
            Kind::While(c, b) => {
                let top = self.pc() as u32;
                let no = self.unless(c)?;
                self.fun().ctl.push(Ctl::Loop { labels, breaks: Vec::new(), nexts: Vec::new() });
                self.statement(b)?;
                self.turn(top);
                no.into_iter().for_each(|n| self.land(n));
                self.done();
            }
            Kind::Do(b, c) => {
                let top = self.pc() as u32;
                self.fun().ctl.push(Ctl::Loop { labels, breaks: Vec::new(), nexts: Vec::new() });
                self.statement(b)?;
                self.nexts();
                self.ex(c)?;
                self.op(Op::JumpT(top));
                self.done();
            }
            Kind::For(first, c, u, b) => self.for_loop(labels, first.as_deref(), c.as_ref(), u.as_ref(), b)?,
            Kind::ForIn(h, e, b) => self.for_each(labels, h, e, b, 0)?,
            Kind::ForOf(h, e, b, wait) => self.for_each(labels, h, e, b, 1 + *wait as u8)?,
            Kind::Return(e) => self.give_back(e.as_ref())?,
            Kind::Break(l) => {
                let at = self.fun().ctl.iter().rposition(|c| match (c, l) {
                    (Ctl::Loop { .. }, None) | (Ctl::Block { plain: true, .. }, None) => true,
                    (Ctl::Loop { labels, .. } | Ctl::Block { labels, .. }, Some(l)) => labels.contains(l),
                    _ => false,
                });
                let Some(at) = at else { return self.fail("there is nothing to break out of") };
                self.leave(at + 1)?;
                let j = self.jump(Op::Jump);
                if let Ctl::Loop { breaks, .. } | Ctl::Block { breaks, .. } = &mut self.fun().ctl[at] {
                    breaks.push(j);
                }
                self.stay(at + 1);
            }
            Kind::Continue(l) => {
                let at = self.fun().ctl.iter().rposition(|c| matches!(c, Ctl::Loop { labels, .. } if l.is_none_or(|l| labels.contains(&l))));
                let Some(at) = at else { return self.fail("there is no loop to continue") };
                self.leave(at + 1)?;
                let j = self.jump(Op::Jump);
                if let Ctl::Loop { nexts, .. } = &mut self.fun().ctl[at] {
                    nexts.push(j);
                }
                self.stay(at + 1);
            }
            Kind::Throw(e) => {
                self.ex(e)?;
                self.op(Op::Throw);
            }
            Kind::Try(b, c, f) => self.try_it(b, c.as_ref(), f.as_ref())?,
            Kind::Switch(e, decls, cases) => {
                self.ex(e)?;
                let t = self.slot();
                self.op(Op::Store(t));
                self.scope(decls);
                for (_, b) in cases {
                    self.hoist(b, false)?;
                }
                let mut at = Vec::new();
                for (c, _) in cases {
                    if let Some(c) = c {
                        self.op(Op::Load(t));
                        self.ex(c)?;
                        self.op(Op::Bin(Bin::Seq));
                        at.push(self.jump(Op::JumpT));
                    } else {
                        at.push(usize::MAX);
                    }
                }
                let other = self.jump(Op::Jump);
                self.fun().ctl.push(Ctl::Block { labels, plain: true, breaks: Vec::new() });
                let mut none = true;
                for ((_, b), at) in cases.iter().zip(at) {
                    if at == usize::MAX {
                        self.land(other);
                        none = false;
                    } else {
                        self.land(at);
                    }
                    self.body(b)?;
                    // Another case may not have gone through this one.
                    if let Some(s) = self.fun().scopes.last_mut() {
                        s.vars.iter_mut().filter(|v| !matches!(v.1.decl, Decl::Var | Decl::Func)).for_each(|v| v.1.ready = false);
                    }
                }
                if none {
                    self.land(other);
                }
                self.done();
                self.fun().scopes.pop();
            }
            Kind::Block(b) if labels.is_empty() => self.block(b)?,
            Kind::Label(l, b) => {
                let mut all = labels;
                all.push(*l);
                if matches!(b.kind, Kind::For(..) | Kind::ForIn(..) | Kind::ForOf(..) | Kind::While(..) | Kind::Do(..) | Kind::Label(..) | Kind::Switch(..)) {
                    self.fun().labels = all;
                    self.statement(b)?;
                } else {
                    self.fun().ctl.push(Ctl::Block { labels: all, plain: false, breaks: Vec::new() });
                    self.statement(b)?;
                    self.done();
                }
            }
            Kind::Block(b) => self.block(b)?,
            Kind::With(o, b) => {
                self.ex(o)?;
                let k = Key::symbol("with");
                self.scope(&[(k, Decl::Var)]);
                self.init(k);
                self.fun().scopes.push(Scope { vars: Vec::new(), with: Some(k) });
                self.statement(b)?;
                self.fun().scopes.pop();
                self.fun().scopes.pop();
            }
        }
        Ok(())
    }

    /// A condition: where it goes when it does not hold.
    fn unless(&mut self, c: &Ex) -> R<Vec<usize>> {
        match c {
            Ex::Paren(e) => self.unless(e),
            Ex::Log(Log::And, a, b) => {
                let mut l = self.unless(a)?;
                l.extend(self.unless(b)?);
                Ok(l)
            }
            Ex::Bin(o @ (Bin::Lt | Bin::Gt | Bin::Le | Bin::Ge | Bin::Seq | Bin::Sne | Bin::Eq | Bin::Ne), a, b) => {
                self.ex(a)?;
                self.ex(b)?;
                self.op(Op::Unless(*o, 0));
                Ok(vec![self.pc() - 1])
            }
            Ex::Un(Un::Not, e) => {
                self.ex(e)?;
                Ok(vec![self.jump(Op::JumpT)])
            }
            e => {
                self.ex(e)?;
                Ok(vec![self.jump(Op::JumpF)])
            }
        }
    }

    fn nexts(&mut self) {
        let l = match self.fun().ctl.last_mut() {
            Some(Ctl::Loop { nexts, .. }) => std::mem::take(nexts),
            _ => Vec::new(),
        };
        l.into_iter().for_each(|j| self.land(j));
    }

    /// The end of a turn: back to the top.
    fn turn(&mut self, top: u32) {
        self.nexts();
        self.op(Op::Jump(top));
    }

    /// The end of a loop, or of a block with a label.
    fn done(&mut self) {
        if let Some(Ctl::Loop { breaks, .. } | Ctl::Block { breaks, .. }) = self.fun().ctl.pop() {
            breaks.into_iter().for_each(|j| self.land(j));
        }
    }

    fn for_loop(&mut self, labels: Vec<Key>, first: Option<&St>, c: Option<&Ex>, u: Option<&Ex>, b: &St) -> R<()> {
        let mut own = Vec::new();
        if let Some(St { kind: Kind::Var(d @ (Decl::Let | Decl::Const), l), .. }) = first {
            let mut names = Vec::new();
            l.iter().for_each(|x| x.0.names(&mut names));
            self.scope(&names.iter().map(|n| (*n, *d)).collect::<Vec<_>>());
            if *d == Decl::Let {
                own = self.fun().scopes.last().map(|s| s.vars.iter().map(|v| v.1.slot).collect()).unwrap_or_default();
            }
        } else {
            self.scope(&[]);
        }
        if let Some(s) = first {
            let keep = std::mem::replace(&mut self.value, false);
            self.statement(s)?;
            self.value = keep;
        }
        own.iter().for_each(|s| self.op(Op::Again(*s)));
        let top = self.pc() as u32;
        let no = match c {
            Some(c) => self.unless(c)?,
            None => Vec::new(),
        };
        self.fun().ctl.push(Ctl::Loop { labels, breaks: Vec::new(), nexts: Vec::new() });
        self.statement(b)?;
        self.nexts();
        own.iter().for_each(|s| self.op(Op::Again(*s)));
        if let Some(u) = u {
            self.drop_ex(u)?;
        }
        self.op(Op::Jump(top));
        no.into_iter().for_each(|n| self.land(n));
        self.done();
        self.fun().scopes.pop();
        Ok(())
    }

    /// `for in` (0), `for of` (1) and `for await` (2).
    fn for_each(&mut self, labels: Vec<Key>, h: &Head, e: &Ex, b: &St, what: u8) -> R<()> {
        self.ex(e)?;
        self.op([Op::IterKeys, Op::Iter, Op::IterAsync][what as usize]);
        let guard = if what > 0 { Some(self.guard()) } else { None };
        self.fun().ctl.push(Ctl::Iter { close: what > 0, guard });
        let top = self.pc() as u32;
        let end = if what == 2 {
            self.op(Op::NextAsync);
            self.op(Op::Await);
            self.op(Op::NextDone(0));
            self.pc() - 1
        } else {
            self.op(Op::Next(0));
            self.pc() - 1
        };
        let names = |q: &Pat| {
            let mut n = Vec::new();
            q.names(&mut n);
            n
        };
        match h {
            Head::Decl(Decl::Var, q) | Head::To(q) => {
                self.scope(&[]);
                self.pattern(q, false)?;
            }
            Head::Decl(d, q) => {
                self.scope(&names(q).into_iter().map(|n| (n, *d)).collect::<Vec<_>>());
                self.pattern(q, true)?;
            }
        }
        self.fun().ctl.push(Ctl::Loop { labels, breaks: Vec::new(), nexts: Vec::new() });
        self.statement(b)?;
        self.turn(top);
        self.fun().scopes.pop();
        let Some(Ctl::Loop { breaks, .. }) = self.fun().ctl.pop() else { return Ok(()) };
        let Some(Ctl::Iter { guard, .. }) = self.fun().ctl.pop() else { return Ok(()) };
        let stop = self.pc();
        let mut over = Vec::new();
        if let Some(g) = guard {
            self.handle(g, stop, true);
            self.op(Op::IterAbort);
        }
        if !breaks.is_empty() {
            breaks.into_iter().for_each(|j| self.land(j));
            self.op(if what > 0 { Op::IterClose } else { Op::Pop2 });
            over.push(self.jump(Op::Jump));
        }
        self.land(end);
        self.op(Op::Pop2);
        over.into_iter().for_each(|j| self.land(j));
        Ok(())
    }

    fn give_back(&mut self, e: Option<&Ex>) -> R<()> {
        match e {
            Some(e) => self.ex(e)?,
            None => self.op(Op::Undef),
        }
        let u = self.fun();
        if u.code.is_async && u.code.generator && e.is_some() {
            self.op(Op::Await);
        }
        let open = self.fun().ctl.iter().any(|c| matches!(c, Ctl::Finally { .. } | Ctl::Iter { .. }));
        if open {
            let t = self.slot();
            self.op(Op::Store(t));
            self.leave(0)?;
            self.op(Op::Load(t));
        }
        if self.fun().code.class == Some(Ctor::Derived) {
            // Anything but an object gives `this`.
            let k = self.jump(Op::KeepSet);
            self.load(key::THIS);
            self.land(k);
        }
        self.op(Op::Return);
        if open {
            self.stay(0);
        }
        Ok(())
    }

    fn try_it(&mut self, b: &Block, c: Option<&(Option<Pat>, Block)>, f: Option<&Rc<Block>>) -> R<()> {
        let mut ends = Vec::new();
        if let Some(f) = f {
            let guard = self.guard();
            self.fun().ctl.push(Ctl::Finally { block: f.clone(), guard });
        }
        if let Some((q, cb)) = c {
            let guard = self.guard();
            self.fun().ctl.push(Ctl::Catch { guard });
            self.block(b)?;
            let end = self.pc();
            let Some(Ctl::Catch { guard }) = self.fun().ctl.pop() else { return Ok(()) };
            ends.push(self.jump(Op::Jump));
            self.handle(guard, end, false);
            match q {
                Some(q) => {
                    let mut names = Vec::new();
                    q.names(&mut names);
                    self.scope(&names.into_iter().map(|n| (n, Decl::Let)).collect::<Vec<_>>());
                    self.pattern(q, true)?;
                    self.block(cb)?;
                    self.fun().scopes.pop();
                }
                None => {
                    self.op(Op::Pop);
                    self.block(cb)?;
                }
            }
        } else {
            self.block(b)?;
        }
        ends.into_iter().for_each(|j| self.land(j));
        if let Some(f) = f {
            let end = self.pc();
            let Some(Ctl::Finally { guard, .. }) = self.fun().ctl.pop() else { return Ok(()) };
            self.block(f)?;
            let over = self.jump(Op::Jump);
            self.handle(guard, end, true);
            let t = self.slot();
            self.op(Op::Store(t));
            self.block(f)?;
            self.op(Op::Load(t));
            self.op(Op::Rethrow);
            self.land(over);
        }
        Ok(())
    }

    // -- Patterns

    /// Another value when the one on the stack is undefined.
    fn or_else(&mut self, d: &Ex, q: &Pat) -> R<()> {
        let over = self.jump(Op::KeepSet);
        self.named(d, if let Pat::Id(k) = q { Some(*k) } else { None })?;
        self.land(over);
        Ok(())
    }

    /// Takes the value on the stack apart. `new` for names that come to be.
    fn pattern(&mut self, q: &Pat, new: bool) -> R<()> {
        match q {
            Pat::Id(k) if new => self.init(*k),
            Pat::Id(k) => self.store(*k),
            Pat::To(e) => {
                let t = self.slot();
                self.op(Op::Store(t));
                self.target(e)?;
                self.op(Op::Load(t));
                self.set(e, false)?;
            }
            Pat::Array(l, rest) => {
                self.op(Op::Iter);
                for x in l {
                    self.op(Op::Take);
                    match x {
                        None => self.op(Op::Pop),
                        Some((q, d)) => {
                            if let Some(d) = d {
                                self.or_else(d, q)?;
                            }
                            self.pattern(q, new)?;
                        }
                    }
                }
                match rest {
                    Some(r) => {
                        self.op(Op::TakeAll);
                        self.pattern(r, new)?;
                        self.op(Op::Pop2);
                    }
                    None => self.op(Op::IterClose),
                }
            }
            Pat::Object(l, rest) => {
                self.op(Op::NeedObject);
                let mut keys = Vec::new();
                for (n, q, d) in l {
                    self.op(Op::Dup);
                    match n {
                        Name::Key(k) => {
                            self.op(Op::Field(*k));
                            keys.push(Ok(*k));
                        }
                        Name::Made(e) => {
                            self.ex(e)?;
                            self.op(Op::ToKey);
                            if rest.is_some() {
                                let t = self.slot();
                                self.op(Op::Dup);
                                self.op(Op::Store(t));
                                keys.push(Err(t));
                            }
                            self.op(Op::Elem);
                        }
                        Name::Private(k) => {
                            let k = self.private(*k)?;
                            self.op(Op::Priv(k));
                        }
                    }
                    if let Some(d) = d {
                        self.or_else(d, q)?;
                    }
                    self.pattern(q, new)?;
                }
                match rest {
                    Some(r) => {
                        for k in &keys {
                            match k {
                                Ok(k) => self.constant(k.value()),
                                Err(t) => self.op(Op::Load(*t)),
                            }
                        }
                        self.op(Op::Rest(keys.len() as u16));
                        self.pattern(r, new)?;
                    }
                    None => self.op(Op::Pop),
                }
            }
        }
        Ok(())
    }

    /// What has to be on the stack before the value that is set.
    fn target(&mut self, e: &Ex) -> R<()> {
        match e {
            Ex::Paren(e) => self.target(e)?,
            Ex::Dot(o, ..) | Ex::Private(o, ..) => self.ex(o)?,
            Ex::At(o, k, _) => {
                self.ex(o)?;
                self.ex(k)?;
            }
            Ex::SuperDot(k) => {
                self.load(key::THIS);
                self.load(key::HOME);
                self.constant(k.value());
            }
            Ex::SuperAt(k) => {
                self.load(key::THIS);
                self.load(key::HOME);
                self.ex(k)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Sets it; the value stays on the stack with `want`.
    fn set(&mut self, e: &Ex, want: bool) -> R<()> {
        match e {
            Ex::Paren(e) => return self.set(e, want),
            Ex::Id(k) => {
                if want {
                    self.op(Op::Dup);
                }
                self.store(*k);
                return Ok(());
            }
            Ex::Dot(_, k, _) if !want => {
                self.op(Op::SetFieldPop(*k));
                return Ok(());
            }
            Ex::At(..) if !want => {
                self.op(Op::SetElemPop);
                return Ok(());
            }
            Ex::Dot(_, k, _) => self.op(Op::SetField(*k)),
            Ex::At(..) => self.op(Op::SetElem),
            Ex::Private(_, k, _) => {
                let k = self.private(*k)?;
                self.op(Op::SetPriv(k));
            }
            Ex::SuperDot(_) | Ex::SuperAt(_) => self.op(Op::SuperSet),
            _ => return self.fail("this takes no value"),
        }
        if !want {
            self.op(Op::Pop);
        }
        Ok(())
    }

    /// The value of a target whose parts are on the stack, and stay there.
    fn get(&mut self, e: &Ex) -> R<()> {
        match e {
            Ex::Paren(e) => self.get(e)?,
            Ex::Id(k) => self.load(*k),
            Ex::Dot(_, k, _) => self.op(Op::FieldKeep(*k)),
            Ex::Private(_, k, _) => {
                let k = self.private(*k)?;
                self.op(Op::PrivKeep(k));
            }
            Ex::At(..) => {
                self.op(Op::Dup2);
                self.op(Op::Elem);
            }
            Ex::SuperDot(_) | Ex::SuperAt(_) => {
                let l = [self.slot(), self.slot(), self.slot()];
                l.iter().rev().for_each(|s| self.op(Op::Store(*s)));
                l.iter().chain(&l).for_each(|s| self.op(Op::Load(*s)));
                self.op(Op::SuperGet);
            }
            _ => return self.fail("this takes no value"),
        }
        Ok(())
    }

    fn private(&mut self, k: Key) -> R<Key> {
        match self.privates.iter().rev().find_map(|l| l.iter().find(|x| x.0 == k)) {
            Some(x) => Ok(x.1),
            None => self.fail(&format!("the class has no #{}", k.text())),
        }
    }

    // -- Expressions

    /// An expression whose value nobody wants.
    fn drop_ex(&mut self, e: &Ex) -> R<()> {
        match e {
            Ex::Paren(e) => return self.drop_ex(e),
            Ex::Assign(h, q, v) => return self.assign(*h, q, v, false),
            Ex::Step(up, _, e) => return self.step(*up, true, e, false),
            Ex::Seq(l) => return l.iter().try_for_each(|e| self.drop_ex(e)),
            Ex::Log(Log::And, a, b) => {
                let no = self.unless(a)?;
                self.drop_ex(b)?;
                no.into_iter().for_each(|n| self.land(n));
                return Ok(());
            }
            Ex::Cond(c, a, b) => {
                let no = self.unless(c)?;
                self.drop_ex(a)?;
                let end = self.jump(Op::Jump);
                no.into_iter().for_each(|n| self.land(n));
                self.drop_ex(b)?;
                self.land(end);
                return Ok(());
            }
            _ => {}
        }
        self.ex(e)?;
        self.op(Op::Pop);
        Ok(())
    }

    /// An expression that a function or a class without a name takes its
    /// name from.
    fn named(&mut self, e: &Ex, name: Option<Key>) -> R<()> {
        match e {
            Ex::Func(f) if f.name.is_none() => self.closure(f, name, None),
            Ex::Class(c) if c.name.is_none() => self.class(c, name),
            e => self.ex(e),
        }
    }

    fn assign(&mut self, h: How, q: &Pat, v: &Ex, want: bool) -> R<()> {
        let id;
        let to = match q {
            Pat::Id(k) => {
                id = Ex::Id(*k);
                &id
            }
            Pat::To(e) => e,
            q => {
                self.ex(v)?;
                if want {
                    self.op(Op::Dup);
                }
                return self.pattern(q, false);
            }
        };
        self.target(to)?;
        let name = if let Pat::Id(k) = q { Some(*k) } else { None };
        match h {
            How::Set => self.named(v, name)?,
            How::Bin(o) => {
                self.get(to)?;
                self.ex(v)?;
                self.op(Op::Bin(o));
            }
            How::Log(o) => {
                self.get(to)?;
                let j = self.jump(match o {
                    Log::And => Op::KeepF,
                    Log::Or => Op::KeepT,
                    Log::Nullish => Op::KeepThere,
                });
                self.named(v, name)?;
                self.set(to, want)?;
                let end = self.jump(Op::Jump);
                self.land(j);
                // What the target needed goes, and the old value stays.
                let mut e = to;
                while let Ex::Paren(x) = e {
                    e = x;
                }
                let under = match e {
                    Ex::Dot(..) | Ex::Private(..) => 1,
                    Ex::At(..) => 2,
                    Ex::SuperDot(_) | Ex::SuperAt(_) => 3,
                    _ => 0,
                };
                if !want {
                    self.op(Op::Pop);
                }
                for _ in 0..under {
                    if want {
                        self.op(Op::Swap);
                    }
                    self.op(Op::Pop);
                }
                self.land(end);
                return Ok(());
            }
        }
        self.set(to, want)
    }

    fn step(&mut self, up: bool, before: bool, e: &Ex, want: bool) -> R<()> {
        self.target(e)?;
        self.get(e)?;
        let o = if up { Op::Inc } else { Op::Dec };
        if before || !want {
            self.op(o);
            return self.set(e, want);
        }
        self.op(Op::Numeric);
        let t = self.slot();
        self.op(Op::Dup);
        self.op(Op::Store(t));
        self.op(o);
        self.set(e, false)?;
        self.op(Op::Load(t));
        Ok(())
    }

    /// Values one after the other on the stack, or one list of them when
    /// some are spread: whether it is that.
    fn list(&mut self, l: &[Ex]) -> R<bool> {
        if !l.iter().any(|e| matches!(e, Ex::Spread(_) | Ex::Hole)) && l.len() < 1000 {
            l.iter().try_for_each(|e| self.ex(e))?;
            return Ok(false);
        }
        self.op(Op::Array(0));
        for e in l {
            match e {
                Ex::Spread(e) => {
                    self.ex(e)?;
                    self.op(Op::PushAll);
                }
                Ex::Hole => self.op(Op::PushHole),
                e => {
                    self.ex(e)?;
                    self.op(Op::Push);
                }
            }
        }
        Ok(true)
    }

    /// What is called, with its `this` below it.
    fn callee(&mut self, f: &Ex) -> R<()> {
        match f {
            Ex::Dot(o, k, opt) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                self.op(Op::FieldKeep(*k));
            }
            Ex::At(o, k, opt) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                self.ex(k)?;
                self.op(Op::ElemKeep);
            }
            Ex::Private(o, k, opt) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                let k = self.private(*k)?;
                self.op(Op::PrivKeep(k));
            }
            Ex::SuperDot(_) | Ex::SuperAt(_) => {
                self.load(key::THIS);
                self.ex(f)?;
            }
            Ex::Paren(e) if matches!(**e, Ex::Dot(..) | Ex::At(..)) => self.callee(e)?,
            // What ends a chain early leaves one value, so `this` comes after.
            f if !self.fun().shorts.is_empty() => {
                self.ex(f)?;
                self.op(Op::Undef);
                self.op(Op::Swap);
            }
            f => {
                self.op(Op::Undef);
                self.ex(f)?;
            }
        }
        Ok(())
    }

    fn short(&mut self, opt: bool, o: fn(u32) -> Op) {
        if opt {
            let j = self.jump(o);
            if let Some(l) = self.fun().shorts.last_mut() {
                l.push(j);
            }
        }
    }

    fn ex(&mut self, e: &Ex) -> R<()> {
        match e {
            Ex::Num(n) => self.constant(Value::Num(*n)),
            Ex::Str(s) => self.constant(Value::Str(s.clone())),
            Ex::Big(b) => self.constant(Value::BigInt(b.clone())),
            Ex::Bool(b) => self.op(if *b { Op::True } else { Op::False }),
            Ex::Null => self.op(Op::Null),
            Ex::Regex(a, b) => {
                let u = self.fun();
                u.code.regexes.push((a.clone(), b.clone()));
                let i = u.code.regexes.len() as u32 - 1;
                self.op(Op::Regex(i));
            }
            Ex::Id(k) => self.load(*k),
            Ex::This => {
                let (r, _) = self.resolve(key::THIS);
                match r {
                    Ref::Global => self.op(Op::GlobLoad(key::THIS)),
                    _ => self.load(key::THIS),
                }
            }
            Ex::NewTarget => match self.resolve(key::NEW_TARGET).0 {
                Ref::Global => self.op(Op::Undef),
                _ => self.load(key::NEW_TARGET),
            },
            Ex::Meta => self.op(Op::Meta),
            Ex::Paren(e) => self.ex(e)?,
            Ex::Template(texts, l) => {
                let mut n = 0;
                for (i, t) in texts.iter().enumerate() {
                    if t.bytes() > 0 || i == 0 && l.is_empty() {
                        self.constant(Value::Str(t.clone()));
                        n += 1;
                    }
                    if let Some(e) = l.get(i) {
                        self.ex(e)?;
                        n += 1;
                    }
                }
                self.op(Op::Template(n));
            }
            Ex::Tagged(f, texts, raws, l) => {
                self.callee(f)?;
                let u = self.fun();
                let at = u.code.consts.len() as u32;
                u.code.consts.push(Value::Num(texts.len() as f64));
                u.code.consts.extend(texts.iter().map(|t| t.clone().map_or(Value::Undef, Value::Str)));
                u.code.consts.extend(raws.iter().map(|t| Value::Str(t.clone())));
                self.op(Op::Tagged(at));
                l.iter().try_for_each(|e| self.ex(e))?;
                self.op(Op::Call(l.len() as u16 + 1));
            }
            Ex::Array(l) => {
                if !self.list(l)? {
                    self.op(Op::Array(l.len() as u16));
                }
            }
            Ex::Object(l) => self.object(l)?,
            Ex::Func(f) => self.closure(f, None, None)?,
            Ex::Class(c) => self.class(c, c.name)?,
            Ex::Un(o, e) => self.un(*o, e)?,
            Ex::Step(up, before, e) => self.step(*up, *before, e, true)?,
            Ex::Bin(o, a, b) => {
                self.ex(a)?;
                self.ex(b)?;
                self.op(Op::Bin(*o));
            }
            Ex::Log(o, a, b) => {
                self.ex(a)?;
                let j = self.jump(match o {
                    Log::And => Op::KeepF,
                    Log::Or => Op::KeepT,
                    Log::Nullish => Op::KeepThere,
                });
                self.ex(b)?;
                self.land(j);
            }
            Ex::Assign(h, q, v) => self.assign(*h, q, v, true)?,
            Ex::Cond(c, a, b) => {
                let no = self.unless(c)?;
                self.ex(a)?;
                let end = self.jump(Op::Jump);
                no.into_iter().for_each(|n| self.land(n));
                self.ex(b)?;
                self.land(end);
            }
            Ex::Call(f, l, opt) => {
                self.callee(f)?;
                self.short(*opt, Op::Short2);
                if self.list(l)? { self.op(Op::CallList) } else { self.op(Op::Call(l.len() as u16)) }
            }
            Ex::New(f, l) => {
                self.ex(f)?;
                if self.list(l)? { self.op(Op::NewList) } else { self.op(Op::New(l.len() as u16)) }
            }
            Ex::Dot(o, k, opt) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                self.op(Op::Field(*k));
            }
            Ex::At(o, k, opt) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                self.ex(k)?;
                self.op(Op::Elem);
            }
            Ex::Private(o, k, opt) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                let k = self.private(*k)?;
                self.op(Op::Priv(k));
            }
            Ex::HasPrivate(k, o) => {
                self.ex(o)?;
                let k = self.private(*k)?;
                self.op(Op::HasPriv(k));
            }
            Ex::Chain(e) => {
                self.fun().shorts.push(Vec::new());
                self.ex(e)?;
                let l = self.fun().shorts.pop().unwrap_or_default();
                l.into_iter().for_each(|j| self.land(j));
            }
            Ex::SuperDot(_) | Ex::SuperAt(_) => {
                self.target(e)?;
                self.op(Op::SuperGet);
            }
            Ex::SuperCall(l) => {
                self.load(key::FN);
                self.load(key::NEW_TARGET);
                if !self.list(l)? {
                    self.op(Op::Array(l.len() as u16));
                }
                self.op(Op::SuperCall);
                self.op(Op::Dup);
                // It may not be there already.
                match self.resolve(key::THIS).0 {
                    Ref::Local(v) => self.op(Op::Store(v.slot)),
                    Ref::Up(i) => self.op(Op::UpStore(i as u16)),
                    Ref::Global => return self.fail("'super' has no place here"),
                }
                self.op(Op::Dup);
                self.load(key::FN);
                self.op(Op::Fields);
            }
            Ex::Seq(l) => {
                for (i, e) in l.iter().enumerate() {
                    if i + 1 < l.len() { self.drop_ex(e)? } else { self.ex(e)? }
                }
            }
            Ex::Yield(e, all) => {
                match e {
                    Some(e) => self.ex(e)?,
                    None => self.op(Op::Undef),
                }
                let wait = self.fun().code.is_async;
                if *all && !wait {
                    self.op(Op::Iter);
                    self.op(Op::Undef);
                    self.op(Op::YieldAll);
                } else if *all {
                    // One after the other.
                    self.op(Op::IterAsync);
                    let top = self.pc() as u32;
                    self.op(Op::NextAsync);
                    self.op(Op::Await);
                    let end = self.jump(Op::NextDone);
                    self.op(Op::Yield);
                    self.op(Op::Pop);
                    self.op(Op::Jump(top));
                    self.land(end);
                    self.op(Op::Pop2);
                    self.op(Op::Undef);
                } else {
                    if wait {
                        self.op(Op::Await);
                    }
                    self.op(Op::Yield);
                }
            }
            Ex::Await(e) => {
                self.ex(e)?;
                self.op(Op::Await);
            }
            Ex::Import(e) => {
                self.ex(e)?;
                self.op(Op::Import);
            }
            Ex::Spread(_) | Ex::Hole => return self.fail("unexpected '...'"),
        }
        Ok(())
    }

    fn un(&mut self, o: Un, e: &Ex) -> R<()> {
        match (o, e) {
            (Un::Typeof, Ex::Id(k)) => {
                self.load_soft(*k, true);
                self.op(Op::Typeof);
            }
            (Un::Delete, Ex::Paren(e)) => self.un(o, e)?,
            (Un::Delete, Ex::Chain(e)) => {
                self.fun().shorts.push(Vec::new());
                self.un(o, e)?;
                let l = self.fun().shorts.pop().unwrap_or_default();
                l.into_iter().for_each(|j| self.land(j));
            }
            (Un::Delete, Ex::Dot(o, k, opt)) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                self.op(Op::DelField(*k));
            }
            (Un::Delete, Ex::At(o, k, opt)) => {
                self.ex(o)?;
                self.short(*opt, Op::Short);
                self.ex(k)?;
                self.op(Op::DelElem);
            }
            (Un::Delete, e) => {
                self.drop_ex(e)?;
                self.op(Op::True);
            }
            (Un::Void, e) => {
                self.drop_ex(e)?;
                self.op(Op::Undef);
            }
            (o, e) => {
                self.ex(e)?;
                self.op(match o {
                    Un::Neg => Op::Neg,
                    Un::Plus => Op::Plus,
                    Un::Not => Op::Not,
                    Un::BitNot => Op::BitNot,
                    _ => Op::Typeof,
                });
            }
        }
        Ok(())
    }

    /// The name of a member, on the stack.
    fn name(&mut self, n: &Name) -> R<()> {
        match n {
            Name::Key(k) => self.constant(k.value()),
            Name::Made(e) => {
                self.ex(e)?;
                self.op(Op::ToKey);
            }
            Name::Private(k) => {
                let k = self.private(*k)?;
                self.constant(Value::Sym(k));
            }
        }
        Ok(())
    }

    fn object(&mut self, l: &[Prop]) -> R<()> {
        self.op(Op::Object);
        for q in l {
            match q {
                Prop::Value(Name::Key(key::PROTO), e) if !matches!(e, Ex::Id(key::PROTO)) && !matches!(e, Ex::Func(f) if f.method) => {
                    self.ex(e)?;
                    self.op(Op::PutProto);
                }
                Prop::Value(Name::Key(k), e) => {
                    match e {
                        Ex::Func(f) if f.method => self.closure(f, Some(*k), Some(0))?,
                        e => self.named(e, Some(*k))?,
                    }
                    self.op(Op::Put(*k));
                }
                Prop::Value(n, e) => {
                    self.name(n)?;
                    match e {
                        Ex::Func(f) if f.method => self.closure(f, None, Some(1))?,
                        e => self.ex(e)?,
                    }
                    self.op(Op::PutElem);
                }
                Prop::Get(n, f) | Prop::Set(n, f) => {
                    self.name(n)?;
                    self.closure(f, f.name, Some(1))?;
                    self.op(Op::PutPair(matches!(q, Prop::Get(..))));
                }
                Prop::Spread(e) => {
                    self.ex(e)?;
                    self.op(Op::PutAll);
                }
                Prop::Cover(..) => return self.fail("unexpected '='"),
            }
        }
        Ok(())
    }

    fn class(&mut self, c: &Class, name: Option<Key>) -> R<()> {
        self.scope(&c.name.iter().map(|n| (*n, Decl::Const)).collect::<Vec<_>>());
        let mut own: Vec<(Key, Key)> = Vec::new();
        for m in &c.members {
            if let Name::Private(k) = m.name {
                if !own.iter().any(|x| x.0 == k) {
                    own.push((k, Key::symbol(&format!("#{}", k.text()))));
                }
            }
        }
        self.privates.push(own);
        if let Some(e) = &c.parent {
            self.ex(e)?;
        }
        let kind = if c.parent.is_some() { Ctor::Derived } else { Ctor::Base };
        let code = match &c.ctor {
            Some(f) => self.function(f, name)?,
            None => {
                // A constructor that only passes on what it gets.
                let mut f = Func { method: true, strict: true, class: Some(kind), from: c.from, to: c.to, ..Func::default() };
                if kind == Ctor::Derived {
                    let all = Key::from("args");
                    f.rest = Some(Pat::Id(all));
                    f.body.push(St { at: c.from as u32, kind: Kind::Ex(Ex::SuperCall(vec![Ex::Spread(Box::new(Ex::Id(all)))])) });
                }
                self.function(&f, name)?
            }
        };
        let u = self.fun();
        u.code.codes.push(code);
        let i = u.code.codes.len() as u32 - 1;
        self.op(Op::Class(i, c.parent.is_some()));
        let mut later = Vec::new();
        for m in &c.members {
            let back = if m.fixed { 2 } else { 1 };
            match &m.what {
                What::Method(f) | What::Get(f) | What::Set(f) => {
                    self.name(&m.name)?;
                    self.closure(f, f.name, Some(back))?;
                    self.op(Op::Member(m.fixed, match m.what {
                        What::Method(_) => 0,
                        What::Get(_) => 1,
                        _ => 2,
                    }));
                }
                What::Field(f) if !m.fixed => {
                    self.name(&m.name)?;
                    match f {
                        Some(f) => self.field(f, 1)?,
                        None => self.op(Op::Undef),
                    }
                    self.op(Op::MemberField);
                }
                What::Field(f) => {
                    let t = self.slot();
                    self.name(&m.name)?;
                    self.op(Op::Store(t));
                    later.push((Some(t), f.as_ref()));
                }
                What::Block(f) => later.push((None, Some(f))),
            }
        }
        // The class is known by its name before its own fields are made.
        if let Some(n) = c.name {
            self.op(Op::Swap);
            self.op(Op::Dup);
            self.init(n);
            self.op(Op::Swap);
        }
        for (t, f) in later {
            match t {
                Some(t) => {
                    self.op(Op::Load(t));
                    match f {
                        Some(f) => self.field(f, 2)?,
                        None => self.op(Op::Undef),
                    }
                    self.op(Op::StaticField);
                }
                None => {
                    if let Some(f) = f {
                        self.closure(f, None, Some(1))?;
                        self.op(Op::StaticBlock);
                    }
                }
            }
        }
        self.op(Op::Pop);
        self.privates.pop();
        self.fun().scopes.pop();
        Ok(())
    }

    /// The function that answers the value of a field.
    fn field(&mut self, f: &Func, back: u16) -> R<()> {
        // A function there takes the name of the field.
        let c = {
            let name = f.name;
            self.function_of_field(f, name)?
        };
        let u = self.fun();
        u.code.codes.push(c);
        let i = u.code.codes.len() as u32 - 1;
        self.op(Op::FnAt(i, back));
        Ok(())
    }

    fn function_of_field(&mut self, f: &Func, name: Option<Key>) -> R<Rc<Code>> {
        if let [St { kind: Kind::Return(Some(e)), .. }] = &f.body[..] {
            if matches!(e, Ex::Func(g) if g.name.is_none()) || matches!(e, Ex::Class(c) if c.name.is_none()) {
                let mut u = Fun::default();
                u.code = Code { name, method: true, strict: true, from: f.from, to: f.to, ..Code::default() };
                u.scopes.push(Scope::default());
                self.funs.push(u);
                let mine = Self::uses(f);
                for (on, k) in [(mine.this, key::THIS), (mine.home, key::HOME), (mine.target, key::NEW_TARGET), (mine.args, key::ARGUMENTS)] {
                    if on {
                        let s = self.declare(k, Decl::Var);
                        let c = &mut self.fun().code;
                        match k {
                            key::THIS => c.this_at = Some(s),
                            key::HOME => c.home_at = Some(s),
                            key::ARGUMENTS => c.args_at = Some(s),
                            _ => c.target_at = Some(s),
                        }
                    }
                }
                self.named(e, name)?;
                self.op(Op::Return);
                return self.close();
            }
        }
        self.function(f, name)
    }
}

/// Leaves out operations that do nothing, and puts some together.
fn squeeze(c: &mut Code) {
    use Op::*;
    let mut aimed = vec![false; c.ops.len() + 1];
    let target = |o: &Op| match *o {
        Jump(t) | JumpF(t) | JumpT(t) | KeepF(t) | KeepT(t) | KeepThere(t) | KeepSet(t) | Short(t) | Short2(t) | Unless(_, t) | Next(t) | NextDone(t) | WithJump(t) => Some(t),
        _ => None,
    };
    c.ops.iter().filter_map(target).for_each(|t| aimed[t as usize] = true);
    c.handlers.iter().for_each(|h| [h.from, h.to, h.target, h.start].iter().for_each(|t| aimed[*t as usize] = true));
    let mut to = Vec::with_capacity(c.ops.len() + 1);
    let mut ops: Vec<Op> = Vec::with_capacity(c.ops.len());
    for (i, o) in c.ops.iter().enumerate() {
        to.push(ops.len() as u32);
        match (*o, ops.last().copied()) {
            (Nop, _) => {}
            (Field(k), Some(Load(s))) if !aimed[i] => {
                *ops.last_mut().unwrap_or(&mut Nop) = LoadField(s, k);
                if let Some(t) = to.last_mut() {
                    *t -= 1;
                }
            }
            (o, _) => ops.push(o),
        }
    }
    to.push(ops.len() as u32);
    for o in &mut ops {
        match o {
            Jump(t) | JumpF(t) | JumpT(t) | KeepF(t) | KeepT(t) | KeepThere(t) | KeepSet(t) | Short(t) | Short2(t) | Unless(_, t) | Next(t) | NextDone(t) | WithJump(t) => *t = to[*t as usize],
            _ => {}
        }
    }
    c.ops = ops;
    c.handlers.iter_mut().for_each(|h| (h.from, h.to, h.target, h.start) = (to[h.from as usize], to[h.to as usize], to[h.target as usize], to[h.start as usize]));
    c.places.iter_mut().for_each(|p| p.0 = to[p.0 as usize]);
}

/// What of its call a function asks for, itself or through an arrow
/// function.
#[derive(Default)]
struct Uses {
    this: bool,
    args: bool,
    home: bool,
    target: bool,
    itself: bool,
}

impl Uses {
    fn function(&mut self, f: &Func) {
        f.params.iter().for_each(|p| {
            self.pat(&p.0);
            p.1.iter().for_each(|e| self.ex(e));
        });
        f.rest.iter().for_each(|p| self.pat(p));
        self.body(&f.body);
    }

    fn body(&mut self, l: &[St]) {
        l.iter().for_each(|s| self.st(s));
    }

    fn pat(&mut self, q: &Pat) {
        match q {
            Pat::Id(_) => {}
            Pat::To(e) => self.ex(e),
            Pat::Array(l, r) => {
                for (q, d) in l.iter().flatten() {
                    self.pat(q);
                    d.iter().for_each(|e| self.ex(e));
                }
                r.iter().for_each(|q| self.pat(q));
            }
            Pat::Object(l, r) => {
                for (n, q, d) in l {
                    self.name(n);
                    self.pat(q);
                    d.iter().for_each(|e| self.ex(e));
                }
                r.iter().for_each(|q| self.pat(q));
            }
        }
    }

    fn name(&mut self, n: &Name) {
        if let Name::Made(e) = n {
            self.ex(e);
        }
    }

    fn head(&mut self, h: &Head) {
        match h {
            Head::Decl(_, q) | Head::To(q) => self.pat(q),
        }
    }

    fn st(&mut self, s: &St) {
        match &s.kind {
            Kind::Var(_, l) => l.iter().for_each(|(q, e)| {
                self.pat(q);
                e.iter().for_each(|e| self.ex(e));
            }),
            Kind::Class(c) => self.class(c),
            Kind::Ex(e) | Kind::Throw(e) | Kind::ExportDefault(e) => self.ex(e),
            Kind::If(c, a, b) => {
                self.ex(c);
                self.st(a);
                b.iter().for_each(|b| self.st(b));
            }
            Kind::For(a, b, c, d) => {
                a.iter().for_each(|s| self.st(s));
                b.iter().chain(c).for_each(|e| self.ex(e));
                self.st(d);
            }
            Kind::ForIn(h, e, b) | Kind::ForOf(h, e, b, _) => {
                self.head(h);
                self.ex(e);
                self.st(b);
            }
            Kind::While(e, b) | Kind::Do(b, e) | Kind::With(e, b) => {
                self.ex(e);
                self.st(b);
            }
            Kind::Return(e) => e.iter().for_each(|e| self.ex(e)),
            Kind::Try(a, c, f) => {
                self.body(&a.body);
                if let Some((q, b)) = c {
                    q.iter().for_each(|q| self.pat(q));
                    self.body(&b.body);
                }
                f.iter().for_each(|b| self.body(&b.body));
            }
            Kind::Switch(e, _, l) => {
                self.ex(e);
                l.iter().for_each(|(c, b)| {
                    c.iter().for_each(|e| self.ex(e));
                    self.body(b);
                });
            }
            Kind::Block(b) => self.body(&b.body),
            Kind::Label(_, s) => self.st(s),
            _ => {}
        }
    }

    fn class(&mut self, c: &Class) {
        c.parent.iter().for_each(|e| self.ex(e));
        c.members.iter().for_each(|m| self.name(&m.name));
    }

    fn list(&mut self, l: &[Ex]) {
        l.iter().for_each(|e| self.ex(e));
    }

    fn ex(&mut self, e: &Ex) {
        match e {
            Ex::This => self.this = true,
            Ex::Id(key::ARGUMENTS) => self.args = true,
            Ex::NewTarget => self.target = true,
            Ex::SuperDot(_) => (self.this, self.home) = (true, true),
            Ex::SuperAt(e) => {
                (self.this, self.home) = (true, true);
                self.ex(e);
            }
            Ex::SuperCall(l) => {
                (self.this, self.target, self.itself) = (true, true, true);
                self.list(l);
            }
            Ex::Func(f) if f.arrow => self.function(f),
            Ex::Class(c) => self.class(c),
            Ex::Template(_, l) | Ex::Array(l) | Ex::Seq(l) => self.list(l),
            Ex::Tagged(f, _, _, l) | Ex::Call(f, l, _) | Ex::New(f, l) => {
                self.ex(f);
                self.list(l);
            }
            Ex::Object(l) => l.iter().for_each(|q| match q {
                Prop::Value(n, e) => {
                    self.name(n);
                    self.ex(e);
                }
                Prop::Get(n, _) | Prop::Set(n, _) => self.name(n),
                Prop::Spread(e) | Prop::Cover(_, e) => self.ex(e),
            }),
            Ex::Un(_, e) | Ex::Step(_, _, e) | Ex::Dot(e, ..) | Ex::Private(e, ..) | Ex::HasPrivate(_, e) | Ex::Chain(e) | Ex::Await(e) | Ex::Import(e) | Ex::Spread(e) | Ex::Paren(e) => self.ex(e),
            Ex::Bin(_, a, b) | Ex::Log(_, a, b) | Ex::At(a, b, _) => {
                self.ex(a);
                self.ex(b);
            }
            Ex::Assign(_, q, v) => {
                self.pat(q);
                self.ex(v);
            }
            Ex::Cond(a, b, c) => [a, b, c].iter().for_each(|e| self.ex(e)),
            Ex::Yield(e, _) => e.iter().for_each(|e| self.ex(e)),
            _ => {}
        }
    }
}

/// What an operation does to the height of the stack: when it goes on, and
/// when it jumps, and where to.
fn effect(ops: &[Op], at: usize) -> (Option<i32>, Option<(u32, i32)>) {
    use Op::*;
    let d = match ops[at] {
        Jump(t) => return (None, Some((t, 0))),
        JumpF(t) | JumpT(t) => return (Some(-1), Some((t, -1))),
        KeepF(t) | KeepT(t) | KeepThere(t) | KeepSet(t) => return (Some(-1), Some((t, 0))),
        Short(t) => return (Some(0), Some((t, 0))),
        Short2(t) => return (Some(0), Some((t, -1))),
        Unless(_, t) => return (Some(-2), Some((t, -2))),
        Next(t) => return (Some(1), Some((t, 0))),
        NextDone(t) => return (Some(0), Some((t, -1))),
        WithJump(t) => return (Some(0), Some((t, if matches!(ops[at - 1], WithGet(..)) { 1 } else { -1 }))),
        Throw | Rethrow | Return | IterAbort => return (None, None),
        Const(_) | Int(_) | Undef | Null | True | False | Hole | Dup | Load(_) | LoadChk(_) | CellLoad(_) | CellLoadChk(_) | UpLoad(_) | UpLoadChk(_) | GlobLoad(_) | GlobSoft(_) | FieldKeep(_) | LoadField(..) | PrivKeep(_) | Object | Fn(_) | FnAt(..) | Regex(_) | Take | TakeAll | NextAsync | Meta | Iter | IterAsync | IterKeys | Tagged(_) => 1,
        Dup2 => 2,
        Pop | Store(_) | StoreChk(_) | CellStore(_) | CellStoreChk(_) | UpStore(_) | UpStoreChk(_) | GlobStore(..) | GlobInit(_) | SetField(_) | Elem | SetPriv(_) | DelElem | Bin(_) | Push | PushAll | Put(_) | PutAll | PutProto | NewList | StaticBlock => -1,
        Pop2 | SetFieldPop(_) | SetElem | Fields | IterClose | PutElem | PutPair(_) | SuperGet | SuperCall | Member(..) | MemberField | StaticField | CallList | YieldAll => -2,
        SetElemPop | SuperSet => -3,
        Call(n) => -(n as i32) - 1,
        New(n) | Rest(n) => -(n as i32),
        Template(n) | Array(n) => 1 - n as i32,
        Class(_, p) => 2 - p as i32,
        _ => 0,
    };
    (Some(d), None)
}

/// Works out how high the stack is where handlers find it, and at most.
fn measure(c: &mut Code) {
    let mut at = vec![i32::MIN; c.ops.len()];
    let mut todo = vec![(0usize, 0i32)];
    let mut most = 0;
    let mut open = vec![true; c.handlers.len()];
    loop {
        while let Some((mut pc, mut d)) = todo.pop() {
            while pc < at.len() && at[pc] == i32::MIN {
                at[pc] = d;
                let (on, jump) = effect(&c.ops, pc);
                debug_assert!(d + on.unwrap_or(0) >= 0, "the stack is empty at {pc} of {:?}", c.name);
                if let Some((t, x)) = jump {
                    todo.push((t as usize, d + x));
                }
                let Some(x) = on else { break };
                (d, pc) = (d + x, pc + 1);
                most = most.max(d);
            }
            debug_assert!(pc >= at.len() || at[pc] == d || at[pc] == i32::MIN || effect(&c.ops, pc).0.is_none() && at[pc] == d, "the stack has {} and {d} at {pc} of {:?}", at[pc], c.name.map(|k| k.text()));
        }
        // What handles a failure is only reached through it.
        let mut more = false;
        for (i, h) in c.handlers.iter_mut().enumerate() {
            if open[i] && at[h.start as usize] != i32::MIN {
                h.depth = at[h.start as usize] as u16;
                todo.push((h.target as usize, h.depth as i32 + 1));
                most = most.max(h.depth as i32 + 1);
                (open[i], more) = (false, true);
            }
        }
        if !more {
            break;
        }
    }
    c.deep = most as u16 + 2;
}
