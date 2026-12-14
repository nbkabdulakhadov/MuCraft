//! Syntax tree of the JavaScript subset (ES5 plus the ES2015–ES2020
//! features the parser accepts).

use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnKind {
    Normal,
    Arrow,
    Method,
    Generator,
    Async,
    AsyncArrow,
    AsyncGenerator,
}

impl FnKind {
    pub fn is_arrow(self) -> bool {
        matches!(self, FnKind::Arrow | FnKind::AsyncArrow)
    }
    pub fn is_async(self) -> bool {
        matches!(self, FnKind::Async | FnKind::AsyncArrow | FnKind::AsyncGenerator)
    }
    pub fn is_generator(self) -> bool {
        matches!(self, FnKind::Generator | FnKind::AsyncGenerator)
    }
}

#[derive(Debug)]
pub struct Param {
    pub pat: Pattern,
    pub default: Option<Expr>,
    pub rest: bool,
}

#[derive(Debug)]
pub struct FuncDef {
    pub name: Option<Rc<str>>,
    pub params: Vec<Param>,
    pub body: Rc<Vec<Stmt>>,
    pub kind: FnKind,
    /// Simple parameter list (no patterns/defaults/rest): fast binding.
    pub simple: bool,
    /// Uses `arguments` (or eval-like features) somewhere in the body.
    pub uses_arguments: bool,
    /// Body contains `yield`/`await` (runs on the coroutine executor).
    pub resumable: bool,
}

#[derive(Debug, Clone)]
pub enum PropKey {
    Static(Rc<str>),
    Computed(Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum Prop {
    Value(PropKey, Expr),
    Getter(PropKey, Rc<FuncDef>),
    Setter(PropKey, Rc<FuncDef>),
    Spread(Expr),
}

#[derive(Debug)]
pub struct ClassMember {
    pub is_static: bool,
    pub key: PropKey,
    pub kind: MemberKind,
}

#[derive(Debug)]
pub enum MemberKind {
    Method(Rc<FuncDef>),
    Getter(Rc<FuncDef>),
    Setter(Rc<FuncDef>),
    Field(Option<Expr>),
}

#[derive(Debug)]
pub struct ClassDef {
    pub name: Option<Rc<str>>,
    pub extends: Option<Expr>,
    pub constructor: Option<Rc<FuncDef>>,
    pub members: Vec<ClassMember>,
}

#[derive(Debug, Clone)]
pub enum Pattern {
    Ident(Rc<str>),
    /// Elements (None = hole) and an optional rest element.
    Array(Vec<Option<(Pattern, Option<Expr>)>>, Option<Box<Pattern>>),
    Object(Vec<(PropKey, Pattern, Option<Expr>)>, Option<Box<Pattern>>),
    /// An assignment target such as `a.b` (destructuring assignment).
    Target(Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum Expr {
    Num(f64),
    BigInt(Rc<super::bigint::BigInt>),
    Str(Rc<str>),
    Template(Vec<Rc<str>>, Vec<Expr>),
    Tagged(Box<Expr>, Vec<Rc<str>>, Vec<Rc<str>>, Vec<Expr>),
    Bool(bool),
    Null,
    Undef,
    Regex(Rc<str>, Rc<str>),
    Ident(Rc<str>),
    This,
    Array(Vec<Expr>),
    Object(Vec<Prop>),
    Func(Rc<FuncDef>),
    Class(Rc<ClassDef>),
    Spread(Box<Expr>),
    Unary(&'static str, Box<Expr>),
    Update(&'static str, bool, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Assign(&'static str, Box<Expr>, Box<Expr>),
    /// Destructuring assignment `[a, b] = …`.
    AssignPattern(Box<Pattern>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// callee, args, optional (`f?.()`)
    Call(Box<Expr>, Vec<Expr>, bool),
    /// A call with an explicit `this` (made by the coroutine lowering).
    CallThis(Box<Expr>, Box<Expr>, Vec<Expr>),
    New(Box<Expr>, Vec<Expr>),
    /// object, key, optional (`a?.b`)
    Member(Box<Expr>, Box<Expr>, bool),
    /// An optional chain: short-circuits to undefined.
    Chain(Box<Expr>),
    SuperCall(Vec<Expr>),
    SuperMember(Box<Expr>),
    NewTarget,
    Seq(Vec<Expr>),
    Yield(Option<Box<Expr>>, bool),
    Await(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarKind {
    Var,
    Let,
    Const,
}

#[derive(Debug, Clone)]
pub enum ForHead {
    Decl(VarKind, Pattern),
    Target(Pattern),
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Var(VarKind, Vec<(Pattern, Option<Expr>)>),
    Func(Rc<FuncDef>),
    Class(Rc<ClassDef>),
    Expr(Expr),
    If(Expr, Rc<Stmt>, Option<Rc<Stmt>>),
    For(Option<Rc<Stmt>>, Option<Expr>, Option<Expr>, Rc<Stmt>),
    ForIn(ForHead, Expr, Rc<Stmt>),
    ForOf(ForHead, Expr, Rc<Stmt>),
    While(Expr, Rc<Stmt>),
    DoWhile(Rc<Stmt>, Expr),
    Return(Option<Expr>),
    Break(Option<Rc<str>>),
    Continue(Option<Rc<str>>),
    Throw(Expr),
    Try(Rc<Vec<Stmt>>, Option<(Option<Pattern>, Rc<Vec<Stmt>>)>, Option<Rc<Vec<Stmt>>>),
    Switch(Expr, Rc<Vec<(Option<Expr>, Vec<Stmt>)>>),
    Block(Rc<Vec<Stmt>>),
    Labeled(Rc<str>, Rc<Stmt>),
    Empty,
}

impl Pattern {
    /// Names bound by the pattern.
    pub fn names(&self, out: &mut Vec<Rc<str>>) {
        match self {
            Pattern::Ident(n) => out.push(n.clone()),
            Pattern::Array(els, rest) => {
                for (p, _) in els.iter().flatten() {
                    p.names(out);
                }
                if let Some(r) = rest {
                    r.names(out);
                }
            }
            Pattern::Object(props, rest) => {
                for (_, p, _) in props {
                    p.names(out);
                }
                if let Some(r) = rest {
                    r.names(out);
                }
            }
            Pattern::Target(_) => {}
        }
    }
}
