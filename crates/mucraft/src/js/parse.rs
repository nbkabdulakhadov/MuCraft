//! Recursive-descent parser for ES5 and the ES2015–ES2020 syntax:
//! let/const, arrow functions, classes (fields, static, getters/setters,
//! extends/super), destructuring, default/rest parameters, spread,
//! template literals (tagged too), for-of / for await, generators, async
//! functions, labels, optional chaining, nullish coalescing, exponent and
//! logical assignment.

use super::ast::*;
use super::lex::{lex, Tok, PUNCTS};
use super::PRIVATE;
use crate::util::deep::{too_deep, Deep};
use std::rc::Rc;

pub type PResult<T> = Result<T, String>;

#[derive(Clone, Copy, Default)]
struct Ctx {
    generator: bool,
    asyncf: bool,
}

pub struct Parser {
    t: Vec<Tok>,
    nl: Vec<bool>,
    p: usize,
    ctx: Ctx,
    /// Set when `arguments` or `yield`/`await` appear in the current function.
    saw_arguments: bool,
    saw_suspend: bool,
    /// Inside a `for (` head, where `in` is not a binary operator.
    no_in: bool,
    /// The label of the `for` statement being parsed (for `for await`).
    for_label: Option<Rc<str>>,
}

fn punct(s: &str) -> &'static str {
    PUNCTS.iter().find(|p| **p == s).copied().unwrap_or("?")
}

const RESERVED: &[&str] = &[
    "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends", "finally", "for", "function", "if",
    "import", "in", "instanceof", "new", "return", "super", "switch", "this", "throw", "try", "typeof", "var", "void", "while", "with",
];

pub fn parse_program(src: &str) -> PResult<Vec<Stmt>> {
    let _deep = Deep::begin();
    let (t, nl) = lex(src)?;
    let mut p = Parser { t, nl, p: 0, ctx: Ctx::default(), saw_arguments: false, saw_suspend: false, no_in: false, for_label: None };
    let mut v = Vec::new();
    while *p.peek() != Tok::Eof {
        v.push(p.stmt()?);
    }
    Ok(v)
}

/// Parses one expression (template literal substitutions).
fn parse_expr_src(src: &str, ctx: Ctx) -> PResult<(Expr, bool, bool)> {
    let (t, nl) = lex(src)?;
    let mut p = Parser { t, nl, p: 0, ctx, saw_arguments: false, saw_suspend: false, no_in: false, for_label: None };
    let e = p.expr()?;
    if *p.peek() != Tok::Eof {
        return Err("unexpected token in template substitution".into());
    }
    Ok((e, p.saw_arguments, p.saw_suspend))
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.t[self.p.min(self.t.len() - 1)]
    }
    fn peek_at(&self, k: usize) -> &Tok {
        &self.t[(self.p + k).min(self.t.len() - 1)]
    }
    fn nl_before(&self) -> bool {
        self.nl.get(self.p).copied().unwrap_or(false)
    }
    fn next(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.p < self.t.len() {
            self.p += 1;
        }
        t
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Punct(p) if *p == s)
    }
    fn is_at(&self, k: usize, s: &str) -> bool {
        matches!(self.peek_at(k), Tok::Punct(p) if *p == s)
    }
    fn is_kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Ident(i) if i == s)
    }
    fn is_kw_at(&self, k: usize, s: &str) -> bool {
        matches!(self.peek_at(k), Tok::Ident(i) if i == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.is(s) {
            self.p += 1;
            true
        } else {
            false
        }
    }
    fn eat_kw(&mut self, s: &str) -> bool {
        if self.is_kw(s) {
            self.p += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, s: &str) -> PResult<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(format!("expected '{s}', found {:?}", self.peek()))
        }
    }
    fn ident(&mut self) -> PResult<Rc<str>> {
        match self.next() {
            Tok::Ident(i) if !RESERVED.contains(&i.as_str()) => {
                if i == "arguments" {
                    self.saw_arguments = true;
                }
                Ok(Rc::from(i.as_str()))
            }
            t => Err(format!("expected identifier, found {t:?}")),
        }
    }
    /// Any identifier name (property names may be reserved words).
    fn name(&mut self) -> PResult<Rc<str>> {
        match self.next() {
            Tok::Ident(i) => Ok(Rc::from(i.as_str())),
            t => Err(format!("expected a name, found {t:?}")),
        }
    }
    fn end_stmt(&mut self) -> PResult<()> {
        if self.eat(";") || self.is("}") || *self.peek() == Tok::Eof || self.nl_before() {
            return Ok(());
        }
        Err(format!("expected ';', found {:?}", self.peek()))
    }

    fn block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect("{")?;
        let mut v = Vec::new();
        while !self.is("}") {
            if *self.peek() == Tok::Eof {
                return Err("unterminated block".into());
            }
            v.push(self.stmt()?);
        }
        self.expect("}")?;
        Ok(v)
    }

    fn var_kind(&self) -> Option<VarKind> {
        match self.peek() {
            Tok::Ident(i) if i == "var" => Some(VarKind::Var),
            Tok::Ident(i) if i == "const" => Some(VarKind::Const),
            // `let` is a declaration when followed by a binding.
            Tok::Ident(i) if i == "let" && matches!(self.peek_at(1), Tok::Ident(_) | Tok::Punct("[") | Tok::Punct("{")) => Some(VarKind::Let),
            _ => None,
        }
    }

    fn binding(&mut self) -> PResult<Pattern> {
        if self.is("[") || self.is("{") {
            let e = self.primary()?;
            return to_pattern(e, true);
        }
        Ok(Pattern::Ident(self.ident()?))
    }

    fn var_decl(&mut self, kind: VarKind, in_for: bool) -> PResult<Stmt> {
        let mut decls = Vec::new();
        loop {
            let pat = self.binding()?;
            let init = if self.eat("=") { Some(if in_for { self.assign_no_in()? } else { self.assign()? }) } else { None };
            decls.push((pat, init));
            if !self.eat(",") {
                break;
            }
        }
        Ok(Stmt::Var(kind, decls))
    }

    /// An error where things are within things without end.
    fn room(&self) -> PResult<()> {
        if too_deep() { Err("too much recursion".into()) } else { Ok(()) }
    }

    pub fn stmt(&mut self) -> PResult<Stmt> {
        self.room()?;
        if self.is("{") {
            return Ok(Stmt::Block(Rc::new(self.block()?)));
        }
        if self.eat(";") {
            return Ok(Stmt::Empty);
        }
        if let Some(kind) = self.var_kind() {
            self.next();
            let s = self.var_decl(kind, false)?;
            self.end_stmt()?;
            return Ok(s);
        }
        if let Tok::Ident(kw) = self.peek().clone() {
            // Labels.
            if self.is_at(1, ":") && !RESERVED.contains(&kw.as_str()) {
                self.p += 2;
                let label: Rc<str> = Rc::from(kw.as_str());
                if self.is_kw_at(0, "for") {
                    self.for_label = Some(label.clone());
                }
                return Ok(Stmt::Labeled(label, Rc::new(self.stmt()?)));
            }
            match kw.as_str() {
                "function" => {
                    self.next();
                    let gen = self.eat("*");
                    let f = self.function(true, if gen { FnKind::Generator } else { FnKind::Normal })?;
                    return Ok(Stmt::Func(f));
                }
                "async" if self.is_kw_at(1, "function") && !self.nl.get(self.p + 1).copied().unwrap_or(false) => {
                    self.p += 2;
                    let gen = self.eat("*");
                    let f = self.function(true, if gen { FnKind::AsyncGenerator } else { FnKind::Async })?;
                    return Ok(Stmt::Func(f));
                }
                "class" => {
                    self.next();
                    let c = self.class(true)?;
                    return Ok(Stmt::Class(c));
                }
                "if" => {
                    self.next();
                    self.expect("(")?;
                    let c = self.expr()?;
                    self.expect(")")?;
                    let t = self.stmt()?;
                    let e = if self.eat_kw("else") { Some(Rc::new(self.stmt()?)) } else { None };
                    return Ok(Stmt::If(c, Rc::new(t), e));
                }
                "while" => {
                    self.next();
                    self.expect("(")?;
                    let c = self.expr()?;
                    self.expect(")")?;
                    return Ok(Stmt::While(c, Rc::new(self.stmt()?)));
                }
                "do" => {
                    self.next();
                    let body = self.stmt()?;
                    if !self.eat_kw("while") {
                        return Err("expected while".into());
                    }
                    self.expect("(")?;
                    let c = self.expr()?;
                    self.expect(")")?;
                    self.eat(";");
                    return Ok(Stmt::DoWhile(Rc::new(body), c));
                }
                "for" => return self.for_stmt(),
                "return" => {
                    self.next();
                    let v = if self.is(";") || self.is("}") || *self.peek() == Tok::Eof || self.nl_before() { None } else { Some(self.expr()?) };
                    self.end_stmt()?;
                    return Ok(Stmt::Return(v));
                }
                "break" | "continue" => {
                    self.next();
                    let label = match self.peek() {
                        Tok::Ident(l) if !self.nl_before() && !RESERVED.contains(&l.as_str()) => {
                            let l = Rc::from(l.as_str());
                            self.next();
                            Some(l)
                        }
                        _ => None,
                    };
                    self.end_stmt()?;
                    return Ok(if kw == "break" { Stmt::Break(label) } else { Stmt::Continue(label) });
                }
                "throw" => {
                    self.next();
                    let e = self.expr()?;
                    self.end_stmt()?;
                    return Ok(Stmt::Throw(e));
                }
                "try" => {
                    self.next();
                    let b = Rc::new(self.block()?);
                    let mut catch = None;
                    let mut fin = None;
                    if self.eat_kw("catch") {
                        let param = if self.eat("(") {
                            let p = self.binding()?;
                            self.expect(")")?;
                            Some(p)
                        } else {
                            None
                        };
                        catch = Some((param, Rc::new(self.block()?)));
                    }
                    if self.eat_kw("finally") {
                        fin = Some(Rc::new(self.block()?));
                    }
                    if catch.is_none() && fin.is_none() {
                        return Err("try without catch or finally".into());
                    }
                    return Ok(Stmt::Try(b, catch, fin));
                }
                "switch" => {
                    self.next();
                    self.expect("(")?;
                    let d = self.expr()?;
                    self.expect(")")?;
                    self.expect("{")?;
                    let mut cases = Vec::new();
                    while !self.eat("}") {
                        let test = if self.eat_kw("case") {
                            Some(self.expr()?)
                        } else if self.eat_kw("default") {
                            None
                        } else {
                            return Err("expected case".into());
                        };
                        self.expect(":")?;
                        let mut body = Vec::new();
                        while !self.is_kw("case") && !self.is_kw("default") && !self.is("}") {
                            if *self.peek() == Tok::Eof {
                                return Err("unterminated switch".into());
                            }
                            body.push(self.stmt()?);
                        }
                        cases.push((test, body));
                    }
                    return Ok(Stmt::Switch(d, Rc::new(cases)));
                }
                "debugger" => {
                    self.next();
                    self.end_stmt()?;
                    return Ok(Stmt::Empty);
                }
                "with" => return Err("'with' statements are not allowed in strict-mode style code".into()),
                _ => {}
            }
        }
        let e = self.expr()?;
        self.end_stmt()?;
        Ok(Stmt::Expr(e))
    }

    fn for_stmt(&mut self) -> PResult<Stmt> {
        let label = self.for_label.take();
        self.next();
        let is_await = self.eat_kw("await");
        self.expect("(")?;
        // Head: declaration or expression, then `in` / `of` / `;`.
        let init: Option<Stmt> = if self.is(";") {
            None
        } else if let Some(kind) = self.var_kind() {
            self.next();
            let pat = self.binding()?;
            if self.is_kw("of") || self.is_kw("in") {
                let of = self.next() == Tok::Ident("of".into());
                let obj = if of { self.assign()? } else { self.expr()? };
                self.expect(")")?;
                let body = self.stmt()?;
                return Ok(self.make_for_each(label.clone(), of, is_await, ForHead::Decl(kind, pat), obj, body));
            }
            let init = if self.eat("=") { Some(self.assign_no_in()?) } else { None };
            let mut decls = vec![(pat, init)];
            while self.eat(",") {
                let pat = self.binding()?;
                let init = if self.eat("=") { Some(self.assign_no_in()?) } else { None };
                decls.push((pat, init));
            }
            Some(Stmt::Var(kind, decls))
        } else {
            let e = self.expr_no_in()?;
            if self.is_kw("of") || self.is_kw("in") {
                let of = self.next() == Tok::Ident("of".into());
                let target = to_pattern(e, false)?;
                let obj = if of { self.assign()? } else { self.expr()? };
                self.expect(")")?;
                let body = self.stmt()?;
                return Ok(self.make_for_each(label.clone(), of, is_await, ForHead::Target(target), obj, body));
            }
            Some(Stmt::Expr(e))
        };
        self.expect(";")?;
        let test = if self.is(";") { None } else { Some(self.expr()?) };
        self.expect(";")?;
        let upd = if self.is(")") { None } else { Some(self.expr()?) };
        self.expect(")")?;
        Ok(Stmt::For(init.map(Rc::new), test, upd, Rc::new(self.stmt()?)))
    }

    /// `for await (x of it)` awaits each value: `for (const $v of it) { x = await $v; … }`.
    fn make_for_each(&mut self, label: Option<Rc<str>>, of: bool, is_await: bool, head: ForHead, obj: Expr, body: Stmt) -> Stmt {
        if !of {
            return Stmt::ForIn(head, obj, Rc::new(body));
        }
        if !is_await {
            return Stmt::ForOf(head, obj, Rc::new(body));
        }
        // for await (head of obj) body  =>
        // { let %it = %asyncIter(obj), %done = false;
        //   try { label: for (;;) { %done = true; let %r = await %it.next();
        //                           if (%r.done) break; %done = false; head = %r.value; body } }
        //   finally { if (!%done && %it.return != null) await %it.return(); } }
        self.saw_suspend = true;
        let id = |s: &str| Expr::Ident(Rc::from(s));
        let it_n = "\u{0}fa_it";
        let done_n = "\u{0}fa_done";
        let r_n = "\u{0}fa_r";
        let mem = |o: &str, k: &str| Expr::Member(Box::new(Expr::Ident(Rc::from(o))), Box::new(Expr::Str(Rc::from(k))), false);
        let set_done = |b: bool| Stmt::Expr(Expr::Assign("=", Box::new(id(done_n)), Box::new(Expr::Bool(b))));
        let value = mem(r_n, "value");
        let bind = match head {
            ForHead::Decl(k, p) => Stmt::Var(k, vec![(p, Some(value))]),
            ForHead::Target(p) => Stmt::Expr(Expr::AssignPattern(Box::new(p), Box::new(value))),
        };
        let next_call = Expr::Call(Box::new(mem(it_n, "next")), vec![], false);
        let loop_body = vec![
            set_done(true),
            Stmt::Var(VarKind::Let, vec![(Pattern::Ident(Rc::from(r_n)), Some(Expr::Await(Box::new(next_call))))]),
            Stmt::If(mem(r_n, "done"), Rc::new(Stmt::Break(None)), None),
            set_done(false),
            bind,
            body,
        ];
        let mut lp = Stmt::For(None, None, None, Rc::new(Stmt::Block(Rc::new(loop_body))));
        if let Some(l) = label {
            lp = Stmt::Labeled(l, Rc::new(lp));
        }
        let ret_call = Expr::Call(Box::new(mem(it_n, "return")), vec![], false);
        let cleanup = Stmt::If(
            Expr::Binary("&&", Box::new(Expr::Unary("!", Box::new(id(done_n)))), Box::new(Expr::Binary("!=", Box::new(mem(it_n, "return")), Box::new(Expr::Null)))),
            Rc::new(Stmt::Expr(Expr::Await(Box::new(ret_call)))),
            None,
        );
        Stmt::Block(Rc::new(vec![
            Stmt::Var(
                VarKind::Let,
                vec![
                    (Pattern::Ident(Rc::from(it_n)), Some(Expr::Call(Box::new(id("\u{0}asyncIter")), vec![obj], false))),
                    (Pattern::Ident(Rc::from(done_n)), Some(Expr::Bool(false))),
                ],
            ),
            Stmt::Try(Rc::new(vec![lp]), None, Some(Rc::new(vec![cleanup]))),
        ]))
    }

    fn params(&mut self) -> PResult<Vec<Param>> {
        self.expect("(")?;
        let mut params = Vec::new();
        while !self.eat(")") {
            let rest = self.eat("...");
            let pat = self.binding()?;
            let default = if !rest && self.eat("=") { Some(self.assign()?) } else { None };
            params.push(Param { pat, default, rest });
            if !self.eat(",") {
                self.expect(")")?;
                break;
            }
        }
        Ok(params)
    }

    /// Parses a function's parameters and body in a fresh context.
    fn function_body(&mut self, name: Option<Rc<str>>, kind: FnKind, params: Option<Vec<Param>>, expr_body: bool) -> PResult<Rc<FuncDef>> {
        let saved = (self.ctx, self.saw_arguments, self.saw_suspend);
        if !kind.is_arrow() {
            self.ctx = Ctx { generator: kind.is_generator(), asyncf: kind.is_async() };
            self.saw_arguments = false;
        } else {
            self.ctx.asyncf = kind.is_async();
            self.ctx.generator = false;
        }
        self.saw_suspend = false;
        let params = match params {
            Some(p) => p,
            None => self.params()?,
        };
        let body = if expr_body {
            let e = self.assign()?;
            vec![Stmt::Return(Some(e))]
        } else {
            self.block()?
        };
        let uses_arguments = self.saw_arguments;
        let resumable = self.saw_suspend;
        self.ctx = saved.0;
        if !kind.is_arrow() {
            self.saw_arguments = saved.1;
        } else {
            self.saw_arguments = saved.1 || uses_arguments;
        }
        self.saw_suspend = saved.2;
        let simple = params.iter().all(|p| !p.rest && p.default.is_none() && matches!(p.pat, Pattern::Ident(_)));
        let body = if resumable { super::lower::lower_body(body) } else { body };
        Ok(Rc::new(FuncDef { name, params, body: Rc::new(body), kind, simple, uses_arguments, resumable: resumable || kind.is_generator() || kind.is_async() }))
    }

    fn function(&mut self, require_name: bool, kind: FnKind) -> PResult<Rc<FuncDef>> {
        let name = match self.peek() {
            Tok::Ident(i) if !RESERVED.contains(&i.as_str()) => Some(self.ident()?),
            _ if require_name => return Err("function name expected".into()),
            _ => None,
        };
        self.function_body(name, kind, None, false)
    }

    fn prop_key(&mut self) -> PResult<PropKey> {
        Ok(match self.next() {
            Tok::Ident(i) => PropKey::Static(Rc::from(i.as_str())),
            Tok::Str(s) => PropKey::Static(Rc::from(s.as_str())),
            Tok::Num(n) => PropKey::Static(Rc::from(super::num_to_str(n).as_str())),
            Tok::BigInt(b) => PropKey::Static(Rc::from(b.to_string_radix(10).as_str())),
            Tok::Punct("[") => {
                let e = self.assign()?;
                self.expect("]")?;
                PropKey::Computed(Box::new(e))
            }
            Tok::Punct("#") => {
                // Private names are hidden properties (see PRIVATE).
                let n = self.name()?;
                PropKey::Static(Rc::from(format!("{PRIVATE}{n}").as_str()))
            }
            t => return Err(format!("bad property name {t:?}")),
        })
    }

    fn class(&mut self, require_name: bool) -> PResult<Rc<ClassDef>> {
        let name = match self.peek() {
            Tok::Ident(i) if i != "extends" && !RESERVED.contains(&i.as_str()) => Some(self.ident()?),
            _ if require_name => return Err("class name expected".into()),
            _ => None,
        };
        let extends = if self.eat_kw("extends") { Some(self.unary()?) } else { None };
        self.expect("{")?;
        let mut constructor = None;
        let mut members = Vec::new();
        while !self.eat("}") {
            if self.eat(";") {
                continue;
            }
            let is_static = self.is_kw("static") && !self.is_at(1, "(") && !self.is_at(1, "=");
            if is_static {
                self.next();
                if self.is("{") {
                    // Static initialization block: a static method run once.
                    let f = self.function_body(None, FnKind::Method, Some(vec![]), false)?;
                    members.push(ClassMember { is_static: true, key: PropKey::Static(Rc::from("\u{0}static")), kind: MemberKind::Method(f) });
                    continue;
                }
            }
            let mut kind = FnKind::Method;
            let mut accessor = None;
            if self.is_kw("async") && !self.is_at(1, "(") && !self.is_at(1, "=") && !self.nl.get(self.p + 1).copied().unwrap_or(false) {
                self.next();
                kind = FnKind::Async;
            }
            if self.eat("*") {
                kind = if kind == FnKind::Async { FnKind::AsyncGenerator } else { FnKind::Generator };
            }
            if (self.is_kw("get") || self.is_kw("set")) && !self.is_at(1, "(") && !self.is_at(1, "=") && !self.is_at(1, ";") && !self.is_at(1, "}") {
                accessor = Some(self.next() == Tok::Ident("get".into()));
            }
            let key = self.prop_key()?;
            if self.is("(") {
                let fk = if kind == FnKind::Method { FnKind::Method } else { kind };
                let f = self.function_body(match &key {
                    PropKey::Static(n) => Some(n.clone()),
                    _ => None,
                }, fk, None, false)?;
                let is_ctor = !is_static && accessor.is_none() && matches!(&key, PropKey::Static(n) if &**n == "constructor");
                if is_ctor {
                    constructor = Some(f);
                } else {
                    members.push(ClassMember {
                        is_static,
                        key,
                        kind: match accessor {
                            Some(true) => MemberKind::Getter(f),
                            Some(false) => MemberKind::Setter(f),
                            None => MemberKind::Method(f),
                        },
                    });
                }
            } else {
                // Field.
                let init = if self.eat("=") {
                    let f = self.function_body(None, FnKind::Arrow, Some(vec![]), true)?;
                    Some(Expr::Call(Box::new(Expr::Func(f)), vec![], false))
                } else {
                    None
                };
                self.end_stmt()?;
                members.push(ClassMember { is_static, key, kind: MemberKind::Field(init) });
            }
        }
        Ok(Rc::new(ClassDef { name, extends, constructor, members }))
    }

    pub fn expr(&mut self) -> PResult<Expr> {
        let e = self.assign()?;
        if self.is(",") {
            let mut v = vec![e];
            while self.eat(",") {
                v.push(self.assign()?);
            }
            return Ok(Expr::Seq(v));
        }
        Ok(e)
    }

    /// Expression where `in` is not a binary operator (for-loop heads).
    fn expr_no_in(&mut self) -> PResult<Expr> {
        let save = self.no_in;
        self.no_in = true;
        let r = self.expr();
        self.no_in = save;
        r
    }

    fn assign_no_in(&mut self) -> PResult<Expr> {
        let save = self.no_in;
        self.no_in = true;
        let r = self.assign();
        self.no_in = save;
        r
    }

    /// Is the parenthesised group at the cursor an arrow parameter list?
    fn arrow_ahead(&self) -> bool {
        let mut depth = 0;
        let mut k = self.p;
        while k < self.t.len() {
            match &self.t[k] {
                Tok::Punct("(") | Tok::Punct("[") | Tok::Punct("{") => depth += 1,
                Tok::Punct(")") | Tok::Punct("]") | Tok::Punct("}") => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(self.t.get(k + 1), Some(Tok::Punct("=>"))) && !self.nl.get(k + 1).copied().unwrap_or(false);
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            k += 1;
        }
        false
    }

    pub fn assign(&mut self) -> PResult<Expr> {
        self.room()?;
        // yield
        if self.ctx.generator && self.is_kw("yield") {
            self.next();
            self.saw_suspend = true;
            let delegate = self.eat("*");
            let has_arg = !(self.nl_before() || self.is(")") || self.is("]") || self.is("}") || self.is(",") || self.is(";") || self.is(":") || *self.peek() == Tok::Eof);
            let arg = if has_arg || delegate { Some(Box::new(self.assign()?)) } else { None };
            return Ok(Expr::Yield(arg, delegate));
        }
        // Arrow functions.
        let is_async = self.is_kw("async") && !self.nl.get(self.p + 1).copied().unwrap_or(false);
        if let Tok::Ident(i) = self.peek().clone() {
            if !RESERVED.contains(&i.as_str()) && self.is_at(1, "=>") {
                let p = Pattern::Ident(self.ident()?);
                self.next();
                return self.arrow(vec![Param { pat: p, default: None, rest: false }], false);
            }
            if is_async && matches!(self.peek_at(1), Tok::Ident(n) if !RESERVED.contains(&n.as_str())) && self.is_at(2, "=>") {
                self.next();
                let p = Pattern::Ident(self.ident()?);
                self.next();
                return self.arrow(vec![Param { pat: p, default: None, rest: false }], true);
            }
        }
        if self.is("(") && self.arrow_ahead() {
            let params = self.params()?;
            self.expect("=>")?;
            return self.arrow(params, false);
        }
        if is_async && self.is_at(1, "(") {
            self.p += 1;
            if self.arrow_ahead() {
                let params = self.params()?;
                self.expect("=>")?;
                return self.arrow(params, true);
            }
            self.p -= 1;
        }
        let lhs = self.cond()?;
        for op in ["=", "+=", "-=", "*=", "/=", "%=", "**=", "&=", "|=", "^=", "<<=", ">>=", ">>>=", "&&=", "||=", "??="] {
            if self.is(op) {
                self.next();
                let rhs = self.assign()?;
                if op == "=" && matches!(lhs, Expr::Array(_) | Expr::Object(_)) {
                    return Ok(Expr::AssignPattern(Box::new(to_pattern(lhs, false)?), Box::new(rhs)));
                }
                if !matches!(lhs, Expr::Ident(_) | Expr::Member(..) | Expr::SuperMember(_)) {
                    return Err("invalid assignment target".into());
                }
                return Ok(Expr::Assign(punct(op), Box::new(lhs), Box::new(rhs)));
            }
        }
        Ok(lhs)
    }

    fn arrow(&mut self, params: Vec<Param>, is_async: bool) -> PResult<Expr> {
        let kind = if is_async { FnKind::AsyncArrow } else { FnKind::Arrow };
        let expr_body = !self.is("{");
        let f = self.function_body(None, kind, Some(params), expr_body)?;
        Ok(Expr::Func(f))
    }

    fn cond(&mut self) -> PResult<Expr> {
        let c = self.binary(0)?;
        if self.eat("?") {
            let save = self.no_in;
            self.no_in = false;
            let a = self.assign()?;
            self.no_in = save;
            self.expect(":")?;
            let b = self.assign()?;
            return Ok(Expr::Cond(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }

    fn binop(&self) -> Option<(&'static str, u8)> {
        let p = match self.peek() {
            Tok::Punct(p) => *p,
            Tok::Ident(i) if i == "instanceof" => return Some(("instanceof", 7)),
            Tok::Ident(i) if i == "in" && !self.no_in => return Some(("in", 7)),
            _ => return None,
        };
        let prec = match p {
            "??" => 1,
            "||" => 1,
            "&&" => 2,
            "|" => 3,
            "^" => 4,
            "&" => 5,
            "==" | "!=" | "===" | "!==" => 6,
            "<" | ">" | "<=" | ">=" => 7,
            "<<" | ">>" | ">>>" => 8,
            "+" | "-" => 9,
            "*" | "/" | "%" => 10,
            "**" => 11,
            _ => return None,
        };
        Some((p, prec))
    }

    fn binary(&mut self, min: u8) -> PResult<Expr> {
        let mut lhs = self.unary()?;
        while let Some((op, prec)) = self.binop() {
            if prec <= min {
                break;
            }
            self.next();
            // `**` is right-associative.
            let rhs = if op == "**" { self.binary(prec - 1)? } else { self.binary(prec)? };
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> PResult<Expr> {
        self.room()?;
        for op in ["!", "-", "+", "~"] {
            if self.is(op) {
                self.next();
                return Ok(Expr::Unary(punct(op), Box::new(self.unary()?)));
            }
        }
        for op in ["++", "--"] {
            if self.is(op) {
                self.next();
                return Ok(Expr::Update(punct(op), true, Box::new(self.unary()?)));
            }
        }
        if let Tok::Ident(k) = self.peek().clone() {
            let op: Option<&'static str> = match k.as_str() {
                "typeof" => Some("typeof"),
                "void" => Some("void"),
                "delete" => Some("delete"),
                _ => None,
            };
            if let Some(op) = op {
                self.next();
                return Ok(Expr::Unary(op, Box::new(self.unary()?)));
            }
            if k == "await" && self.ctx.asyncf {
                self.next();
                self.saw_suspend = true;
                return Ok(Expr::Await(Box::new(self.unary()?)));
            }
        }
        let mut e = self.postfix()?;
        if !self.nl_before() {
            for op in ["++", "--"] {
                if self.is(op) {
                    self.next();
                    e = Expr::Update(punct(op), false, Box::new(e));
                }
            }
        }
        Ok(e)
    }

    fn args(&mut self) -> PResult<Vec<Expr>> {
        let mut a = Vec::new();
        while !self.eat(")") {
            if self.eat("...") {
                a.push(Expr::Spread(Box::new(self.assign()?)));
            } else {
                a.push(self.assign()?);
            }
            if !self.eat(",") {
                self.expect(")")?;
                break;
            }
        }
        Ok(a)
    }

    fn template(&mut self, cooked: Vec<String>, exprs: Vec<String>) -> PResult<(Vec<Rc<str>>, Vec<Expr>)> {
        let mut es = Vec::new();
        for src in exprs {
            let (e, args, susp) = parse_expr_src(&src, self.ctx)?;
            self.saw_arguments |= args;
            self.saw_suspend |= susp;
            es.push(e);
        }
        Ok((cooked.iter().map(|s| Rc::from(s.as_str())).collect(), es))
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = if self.is_kw("new") {
            self.next();
            if self.eat(".") {
                let t = self.name()?;
                if &*t != "target" {
                    return Err("expected new.target".into());
                }
                Expr::NewTarget
            } else {
                let mut callee = if self.is_kw("new") { self.postfix_new()? } else { self.primary()? };
                loop {
                    if self.eat(".") {
                        let n = self.name()?;
                        callee = Expr::Member(Box::new(callee), Box::new(Expr::Str(n)), false);
                    } else if self.eat("[") {
                        let i = self.expr()?;
                        self.expect("]")?;
                        callee = Expr::Member(Box::new(callee), Box::new(i), false);
                    } else {
                        break;
                    }
                }
                let args = if self.eat("(") { self.args()? } else { vec![] };
                Expr::New(Box::new(callee), args)
            }
        } else if self.is_kw("super") {
            self.next();
            if self.eat("(") {
                Expr::SuperCall(self.args()?)
            } else if self.eat(".") {
                Expr::SuperMember(Box::new(Expr::Str(self.name()?)))
            } else if self.eat("[") {
                let k = self.expr()?;
                self.expect("]")?;
                Expr::SuperMember(Box::new(k))
            } else {
                return Err("unexpected super".into());
            }
        } else {
            self.primary()?
        };
        let mut chained = false;
        loop {
            if self.eat(".") {
                let n = if self.eat("#") { Rc::from(format!("{PRIVATE}{}", self.name()?).as_str()) } else { self.name()? };
                e = Expr::Member(Box::new(e), Box::new(Expr::Str(n)), false);
            } else if self.eat("?.") {
                chained = true;
                if self.eat("(") {
                    let a = self.args()?;
                    e = Expr::Call(Box::new(e), a, true);
                } else if self.eat("[") {
                    let i = self.expr()?;
                    self.expect("]")?;
                    e = Expr::Member(Box::new(e), Box::new(i), true);
                } else {
                    let n = self.name()?;
                    e = Expr::Member(Box::new(e), Box::new(Expr::Str(n)), true);
                }
            } else if self.eat("[") {
                let i = self.expr()?;
                self.expect("]")?;
                e = Expr::Member(Box::new(e), Box::new(i), false);
            } else if self.eat("(") {
                let a = self.args()?;
                e = Expr::Call(Box::new(e), a, false);
            } else if let Tok::Template(cooked, raw, exprs) = self.peek().clone() {
                self.next();
                let (c, es) = self.template(cooked, exprs)?;
                e = Expr::Tagged(Box::new(e), c, raw.iter().map(|s| Rc::from(s.as_str())).collect(), es);
            } else {
                break;
            }
        }
        if chained {
            e = Expr::Chain(Box::new(e));
        }
        Ok(e)
    }

    fn postfix_new(&mut self) -> PResult<Expr> {
        self.postfix()
    }

    fn primary(&mut self) -> PResult<Expr> {
        match self.next() {
            // `#x in obj` (an ergonomic brand check).
            Tok::Punct("#") => {
                let n = self.name()?;
                if !self.is_kw_at(0, "in") {
                    return Err(format!("unexpected private name #{n}"));
                }
                Ok(Expr::Str(Rc::from(format!("{PRIVATE}{n}").as_str())))
            }
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::BigInt(b) => Ok(Expr::BigInt(Rc::new(b))),
            Tok::Str(s) => Ok(Expr::Str(Rc::from(s.as_str()))),
            Tok::Template(cooked, _, exprs) => {
                let (c, es) = self.template(cooked, exprs)?;
                Ok(Expr::Template(c, es))
            }
            Tok::Regex(p, f) => {
                super::regex::Regex::new(&p, &f).map_err(|e| format!("invalid regular expression /{p}/: {e}"))?;
                Ok(Expr::Regex(Rc::from(p.as_str()), Rc::from(f.as_str())))
            }
            Tok::Punct("(") => {
                let save = self.no_in;
                self.no_in = false;
                let e = self.expr()?;
                self.no_in = save;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Punct("[") => {
                let mut v = Vec::new();
                while !self.eat("]") {
                    if self.is(",") {
                        self.next();
                        v.push(Expr::Undef);
                        continue;
                    }
                    if self.eat("...") {
                        v.push(Expr::Spread(Box::new(self.assign()?)));
                    } else {
                        v.push(self.assign()?);
                    }
                    if !self.eat(",") {
                        self.expect("]")?;
                        break;
                    }
                }
                Ok(Expr::Array(v))
            }
            Tok::Punct("{") => {
                let mut v = Vec::new();
                while !self.eat("}") {
                    if self.eat("...") {
                        v.push(Prop::Spread(self.assign()?));
                    } else {
                        let mut kind = FnKind::Method;
                        if self.is_kw("async") && !self.is_at(1, ":") && !self.is_at(1, "(") && !self.is_at(1, ",") && !self.is_at(1, "}") {
                            self.next();
                            kind = FnKind::Async;
                        }
                        if self.eat("*") {
                            kind = if kind == FnKind::Async { FnKind::AsyncGenerator } else { FnKind::Generator };
                        }
                        let accessor = if (self.is_kw("get") || self.is_kw("set")) && !self.is_at(1, ":") && !self.is_at(1, "(") && !self.is_at(1, ",") && !self.is_at(1, "}") {
                            Some(self.next() == Tok::Ident("get".into()))
                        } else {
                            None
                        };
                        let shorthand_name = match self.peek() {
                            Tok::Ident(i) => Some(i.clone()),
                            _ => None,
                        };
                        let key = self.prop_key()?;
                        if self.is("(") {
                            let f = self.function_body(match &key {
                                PropKey::Static(n) => Some(n.clone()),
                                _ => None,
                            }, kind, None, false)?;
                            v.push(match accessor {
                                Some(true) => Prop::Getter(key, f),
                                Some(false) => Prop::Setter(key, f),
                                None => Prop::Value(key, Expr::Func(f)),
                            });
                        } else if self.eat(":") {
                            v.push(Prop::Value(key, self.assign()?));
                        } else if let Some(n) = shorthand_name {
                            // `{a}` and, in patterns, `{a = 1}`.
                            if n == "arguments" {
                                self.saw_arguments = true;
                            }
                            let id = Expr::Ident(Rc::from(n.as_str()));
                            if self.eat("=") {
                                let d = self.assign()?;
                                v.push(Prop::Value(key, Expr::Assign("=", Box::new(id), Box::new(d))));
                            } else {
                                v.push(Prop::Value(key, id));
                            }
                        } else {
                            return Err("expected ':' in object literal".into());
                        }
                    }
                    if !self.eat(",") {
                        self.expect("}")?;
                        break;
                    }
                }
                Ok(Expr::Object(v))
            }
            Tok::Ident(i) => Ok(match i.as_str() {
                "true" => Expr::Bool(true),
                "false" => Expr::Bool(false),
                "null" => Expr::Null,
                "this" => Expr::This,
                "function" => {
                    let gen = self.eat("*");
                    Expr::Func(self.function(false, if gen { FnKind::Generator } else { FnKind::Normal })?)
                }
                "async" if self.is_kw("function") && !self.nl_before() => {
                    self.next();
                    let gen = self.eat("*");
                    Expr::Func(self.function(false, if gen { FnKind::AsyncGenerator } else { FnKind::Async })?)
                }
                "class" => Expr::Class(self.class(false)?),
                _ if RESERVED.contains(&i.as_str()) => return Err(format!("unexpected keyword {i}")),
                _ => {
                    if i == "arguments" {
                        self.saw_arguments = true;
                    }
                    Expr::Ident(Rc::from(i.as_str()))
                }
            }),
            t => Err(format!("unexpected token {t:?}")),
        }
    }
}

/// Converts an array/object literal (or target) into a pattern.
fn to_pattern(e: Expr, binding: bool) -> PResult<Pattern> {
    Ok(match e {
        Expr::Ident(n) => Pattern::Ident(n),
        Expr::Member(..) | Expr::SuperMember(_) if !binding => Pattern::Target(Box::new(e)),
        Expr::Array(items) => {
            let mut els = Vec::new();
            let mut rest = None;
            let n = items.len();
            for (i, it) in items.into_iter().enumerate() {
                match it {
                    Expr::Undef => els.push(None),
                    Expr::Spread(inner) if i + 1 == n => rest = Some(Box::new(to_pattern(*inner, binding)?)),
                    Expr::Assign("=", t, d) => els.push(Some((to_pattern(*t, binding)?, Some(*d)))),
                    Expr::AssignPattern(p, d) => els.push(Some((*p, Some(*d)))),
                    other => els.push(Some((to_pattern(other, binding)?, None))),
                }
            }
            Pattern::Array(els, rest)
        }
        Expr::Object(props) => {
            let mut ps = Vec::new();
            let mut rest = None;
            for p in props {
                match p {
                    Prop::Value(k, Expr::Assign("=", t, d)) => ps.push((k, to_pattern(*t, binding)?, Some(*d))),
                    Prop::Value(k, Expr::AssignPattern(p, d)) => ps.push((k, *p, Some(*d))),
                    Prop::Value(k, v) => ps.push((k, to_pattern(v, binding)?, None)),
                    Prop::Spread(e) => rest = Some(Box::new(to_pattern(e, binding)?)),
                    _ => return Err("invalid destructuring pattern".into()),
                }
            }
            Pattern::Object(ps, rest)
        }
        Expr::AssignPattern(p, _) => *p,
        _ => return Err("invalid destructuring target".into()),
    })
}
