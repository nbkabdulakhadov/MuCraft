//! A compact JavaScript interpreter (ES5 subset) for PDF form scripts:
//! expressions, functions/closures with prototypes and `new`, objects and
//! arrays, control flow, exceptions, regular expressions, `Date`, `JSON`
//! and the standard built-ins that form scripts use. Getters/setters,
//! strict mode and ES6+ syntax are not implemented.

pub mod date;
pub mod regex;
mod stdlib;

pub use stdlib::make_date;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

// ---------------------------------------------------------------------------
// Lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Punct(&'static str),
    /// Regular expression literal: (pattern, flags).
    Regex(String, String),
    Eof,
}

/// Can a `/` after this token start a regular expression literal?
fn regex_allowed(prev: Option<&Tok>) -> bool {
    match prev {
        None => true,
        Some(Tok::Num(_)) | Some(Tok::Str(_)) | Some(Tok::Regex(..)) => false,
        Some(Tok::Punct(p)) => !matches!(*p, ")" | "]" | "++" | "--"),
        Some(Tok::Ident(i)) => matches!(
            i.as_str(),
            "return" | "typeof" | "case" | "do" | "else" | "in" | "instanceof" | "new" | "delete" | "void" | "throw"
        ),
        Some(Tok::Eof) => false,
    }
}

const PUNCTS: &[&str] = &[
    ">>>=", "===", "!==", ">>>", "<<=", ">>=", "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=",
    "|=", "^=", "<<", ">>", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~",
    "?", ":", "=", ".",
];

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let b: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && b.get(i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false)) {
            let s = i;
            if c == '0' && matches!(b.get(i + 1), Some('x') | Some('X')) {
                i += 2;
                while i < b.len() && b[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let h: String = b[s + 2..i].iter().collect();
                out.push(Tok::Num(i64::from_str_radix(&h, 16).unwrap_or(0) as f64));
                continue;
            }
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == '.') {
                i += 1;
            }
            if i < b.len() && (b[i] == 'e' || b[i] == 'E') {
                i += 1;
                if i < b.len() && (b[i] == '+' || b[i] == '-') {
                    i += 1;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let t: String = b[s..i].iter().collect();
            out.push(Tok::Num(t.parse().map_err(|_| format!("bad number {t}"))?));
            continue;
        }
        if c == '"' || c == '\'' {
            let q = c;
            i += 1;
            let mut s = String::new();
            while i < b.len() && b[i] != q {
                if b[i] == '\\' && i + 1 < b.len() {
                    i += 1;
                    match b[i] {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        'b' => s.push('\u{8}'),
                        'f' => s.push('\u{c}'),
                        'v' => s.push('\u{b}'),
                        '0' => s.push('\0'),
                        'u' if i + 4 < b.len() => {
                            let h: String = b[i + 1..i + 5].iter().collect();
                            if let Some(ch) = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                                s.push(ch);
                            }
                            i += 4;
                        }
                        'x' if i + 2 < b.len() => {
                            let h: String = b[i + 1..i + 3].iter().collect();
                            if let Some(ch) = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                                s.push(ch);
                            }
                            i += 2;
                        }
                        '\n' => {}
                        o => s.push(o),
                    }
                } else {
                    s.push(b[i]);
                }
                i += 1;
            }
            i += 1;
            out.push(Tok::Str(s));
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let s = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '$') {
                i += 1;
            }
            out.push(Tok::Ident(b[s..i].iter().collect()));
            continue;
        }
        if c == '/' && regex_allowed(out.last()) {
            let mut j = i + 1;
            let mut in_class = false;
            let mut pat = String::new();
            loop {
                let Some(&ch) = b.get(j) else { return Err("unterminated regular expression".into()) };
                if ch == '\n' {
                    return Err("unterminated regular expression".into());
                }
                if ch == '\\' {
                    pat.push(ch);
                    if let Some(&n) = b.get(j + 1) {
                        pat.push(n);
                    }
                    j += 2;
                    continue;
                }
                if ch == '[' {
                    in_class = true;
                } else if ch == ']' {
                    in_class = false;
                } else if ch == '/' && !in_class {
                    break;
                }
                pat.push(ch);
                j += 1;
            }
            j += 1;
            let fs = j;
            while j < b.len() && b[j].is_alphanumeric() {
                j += 1;
            }
            out.push(Tok::Regex(pat, b[fs..j].iter().collect()));
            i = j;
            continue;
        }
        let rest: String = b[i..(i + 4).min(b.len())].iter().collect();
        match PUNCTS.iter().find(|p| rest.starts_with(**p)) {
            Some(p) => {
                out.push(Tok::Punct(p));
                i += p.chars().count();
            }
            None => return Err(format!("unexpected character '{c}'")),
        }
    }
    out.push(Tok::Eof);
    Ok(out)
}

// ---------------------------------------------------------------------------
// AST

#[derive(Debug)]
pub struct FuncDef {
    name: Option<Rc<str>>,
    params: Vec<Rc<str>>,
    body: Vec<Stmt>,
}

#[derive(Debug)]
enum Expr {
    Num(f64),
    Str(Rc<str>),
    Bool(bool),
    Null,
    Undef,
    Regex(Rc<str>, Rc<str>),
    Ident(Rc<str>),
    This,
    Array(Vec<Expr>),
    Object(Vec<(Rc<str>, Expr)>),
    Func(Rc<FuncDef>),
    Unary(&'static str, Box<Expr>),
    Update(&'static str, bool, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Assign(&'static str, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    New(Box<Expr>, Vec<Expr>),
    Member(Box<Expr>, Box<Expr>),
    Seq(Vec<Expr>),
}

#[derive(Debug)]
enum Stmt {
    Var(Vec<(Rc<str>, Option<Expr>)>),
    Func(Rc<FuncDef>),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    ForIn(Rc<str>, Expr, Box<Stmt>),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Return(Option<Expr>),
    Break,
    Continue,
    Throw(Expr),
    Try(Vec<Stmt>, Option<(Rc<str>, Vec<Stmt>)>, Option<Vec<Stmt>>),
    Switch(Expr, Vec<(Option<Expr>, Vec<Stmt>)>),
    Block(Vec<Stmt>),
    Empty,
}

// ---------------------------------------------------------------------------
// Parser

struct Parser {
    t: Vec<Tok>,
    p: usize,
}

type PResult<T> = Result<T, String>;

impl Parser {
    fn peek(&self) -> &Tok {
        &self.t[self.p.min(self.t.len() - 1)]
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
    fn is_kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Ident(i) if i == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.is(s) {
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
            Tok::Ident(i) => Ok(Rc::from(i.as_str())),
            t => Err(format!("expected identifier, found {t:?}")),
        }
    }

    fn program(&mut self) -> PResult<Vec<Stmt>> {
        let mut v = Vec::new();
        while *self.peek() != Tok::Eof {
            v.push(self.stmt()?);
        }
        Ok(v)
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

    fn end_stmt(&mut self) {
        self.eat(";");
    }

    fn var_decl(&mut self) -> PResult<Stmt> {
        let mut decls = Vec::new();
        loop {
            let name = self.ident()?;
            let init = if self.eat("=") { Some(self.assign()?) } else { None };
            decls.push((name, init));
            if !self.eat(",") {
                break;
            }
        }
        Ok(Stmt::Var(decls))
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        if self.is("{") {
            return Ok(Stmt::Block(self.block()?));
        }
        if self.eat(";") {
            return Ok(Stmt::Empty);
        }
        if let Tok::Ident(kw) = self.peek().clone() {
            match kw.as_str() {
                "var" | "let" | "const" => {
                    self.next();
                    let s = self.var_decl()?;
                    self.end_stmt();
                    return Ok(s);
                }
                "function" => {
                    self.next();
                    let f = self.function(true)?;
                    return Ok(Stmt::Func(f));
                }
                "if" => {
                    self.next();
                    self.expect("(")?;
                    let c = self.expr()?;
                    self.expect(")")?;
                    let t = self.stmt()?;
                    let e = if self.is_kw("else") {
                        self.next();
                        Some(Box::new(self.stmt()?))
                    } else {
                        None
                    };
                    return Ok(Stmt::If(c, Box::new(t), e));
                }
                "while" => {
                    self.next();
                    self.expect("(")?;
                    let c = self.expr()?;
                    self.expect(")")?;
                    return Ok(Stmt::While(c, Box::new(self.stmt()?)));
                }
                "do" => {
                    self.next();
                    let body = self.stmt()?;
                    if !self.is_kw("while") {
                        return Err("expected while".into());
                    }
                    self.next();
                    self.expect("(")?;
                    let c = self.expr()?;
                    self.expect(")")?;
                    self.end_stmt();
                    return Ok(Stmt::DoWhile(Box::new(body), c));
                }
                "for" => {
                    self.next();
                    self.expect("(")?;
                    // for (var x in obj) / for (x in obj)
                    let save = self.p;
                    let has_var = self.is_kw("var") || self.is_kw("let") || self.is_kw("const");
                    if has_var {
                        self.next();
                    }
                    if let Tok::Ident(name) = self.peek().clone() {
                        self.next();
                        if self.is_kw("in") {
                            self.next();
                            let obj = self.expr()?;
                            self.expect(")")?;
                            return Ok(Stmt::ForIn(Rc::from(name.as_str()), obj, Box::new(self.stmt()?)));
                        }
                    }
                    self.p = save;
                    let init = if self.is(";") {
                        None
                    } else if self.is_kw("var") || self.is_kw("let") || self.is_kw("const") {
                        self.next();
                        Some(Box::new(self.var_decl()?))
                    } else {
                        Some(Box::new(Stmt::Expr(self.expr()?)))
                    };
                    self.expect(";")?;
                    let test = if self.is(";") { None } else { Some(self.expr()?) };
                    self.expect(";")?;
                    let upd = if self.is(")") { None } else { Some(self.expr()?) };
                    self.expect(")")?;
                    return Ok(Stmt::For(init, test, upd, Box::new(self.stmt()?)));
                }
                "return" => {
                    self.next();
                    let v = if self.is(";") || self.is("}") || *self.peek() == Tok::Eof { None } else { Some(self.expr()?) };
                    self.end_stmt();
                    return Ok(Stmt::Return(v));
                }
                "break" => {
                    self.next();
                    self.end_stmt();
                    return Ok(Stmt::Break);
                }
                "continue" => {
                    self.next();
                    self.end_stmt();
                    return Ok(Stmt::Continue);
                }
                "throw" => {
                    self.next();
                    let e = self.expr()?;
                    self.end_stmt();
                    return Ok(Stmt::Throw(e));
                }
                "try" => {
                    self.next();
                    let b = self.block()?;
                    let mut catch = None;
                    let mut fin = None;
                    if self.is_kw("catch") {
                        self.next();
                        self.expect("(")?;
                        let n = self.ident()?;
                        self.expect(")")?;
                        catch = Some((n, self.block()?));
                    }
                    if self.is_kw("finally") {
                        self.next();
                        fin = Some(self.block()?);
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
                        let test = if self.is_kw("case") {
                            self.next();
                            Some(self.expr()?)
                        } else if self.is_kw("default") {
                            self.next();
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
                    return Ok(Stmt::Switch(d, cases));
                }
                _ => {}
            }
        }
        let e = self.expr()?;
        self.end_stmt();
        Ok(Stmt::Expr(e))
    }

    fn function(&mut self, require_name: bool) -> PResult<Rc<FuncDef>> {
        let name = match self.peek() {
            Tok::Ident(_) => Some(self.ident()?),
            _ if require_name => return Err("function name expected".into()),
            _ => None,
        };
        self.expect("(")?;
        let mut params = Vec::new();
        while !self.eat(")") {
            params.push(self.ident()?);
            if !self.eat(",") {
                self.expect(")")?;
                break;
            }
        }
        let body = self.block()?;
        Ok(Rc::new(FuncDef { name, params, body }))
    }

    fn expr(&mut self) -> PResult<Expr> {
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

    fn assign(&mut self) -> PResult<Expr> {
        let lhs = self.cond()?;
        for op in ["=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ">>>="] {
            if self.is(op) {
                self.next();
                let rhs = self.assign()?;
                let op: &'static str = PUNCTS.iter().find(|p| **p == op).unwrap();
                return Ok(Expr::Assign(op, Box::new(lhs), Box::new(rhs)));
            }
        }
        Ok(lhs)
    }

    fn cond(&mut self) -> PResult<Expr> {
        let c = self.binary(0)?;
        if self.eat("?") {
            let a = self.assign()?;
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
            Tok::Ident(i) if i == "in" => return Some(("in", 7)),
            _ => return None,
        };
        let prec = match p {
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
            let rhs = self.binary(prec)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> PResult<Expr> {
        for op in ["!", "-", "+", "~"] {
            if self.is(op) {
                self.next();
                let op: &'static str = PUNCTS.iter().find(|p| **p == op).unwrap();
                return Ok(Expr::Unary(op, Box::new(self.unary()?)));
            }
        }
        for op in ["++", "--"] {
            if self.is(op) {
                self.next();
                let op: &'static str = PUNCTS.iter().find(|p| **p == op).unwrap();
                return Ok(Expr::Update(op, true, Box::new(self.unary()?)));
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
        }
        let mut e = self.postfix()?;
        for op in ["++", "--"] {
            if self.is(op) {
                self.next();
                let op: &'static str = PUNCTS.iter().find(|p| **p == op).unwrap();
                e = Expr::Update(op, false, Box::new(e));
            }
        }
        Ok(e)
    }

    fn args(&mut self) -> PResult<Vec<Expr>> {
        let mut a = Vec::new();
        while !self.eat(")") {
            a.push(self.assign()?);
            if !self.eat(",") {
                self.expect(")")?;
                break;
            }
        }
        Ok(a)
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = if self.is_kw("new") {
            self.next();
            let callee = self.primary()?;
            let mut callee = callee;
            while self.eat(".") {
                let n = self.ident()?;
                callee = Expr::Member(Box::new(callee), Box::new(Expr::Str(n)));
            }
            let args = if self.eat("(") { self.args()? } else { vec![] };
            Expr::New(Box::new(callee), args)
        } else {
            self.primary()?
        };
        loop {
            if self.eat(".") {
                let n = self.ident()?;
                e = Expr::Member(Box::new(e), Box::new(Expr::Str(n)));
            } else if self.eat("[") {
                let i = self.expr()?;
                self.expect("]")?;
                e = Expr::Member(Box::new(e), Box::new(i));
            } else if self.eat("(") {
                let a = self.args()?;
                e = Expr::Call(Box::new(e), a);
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn primary(&mut self) -> PResult<Expr> {
        match self.next() {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Str(s) => Ok(Expr::Str(Rc::from(s.as_str()))),
            Tok::Punct("(") => {
                let e = self.expr()?;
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
                    v.push(self.assign()?);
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
                    let key: Rc<str> = match self.next() {
                        Tok::Ident(i) => Rc::from(i.as_str()),
                        Tok::Str(s) => Rc::from(s.as_str()),
                        Tok::Num(n) => Rc::from(num_to_str(n).as_str()),
                        t => return Err(format!("bad object key {t:?}")),
                    };
                    self.expect(":")?;
                    v.push((key, self.assign()?));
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
                "undefined" => Expr::Undef,
                "this" => Expr::This,
                "function" => Expr::Func(self.function(false)?),
                _ => Expr::Ident(Rc::from(i.as_str())),
            }),
            Tok::Regex(p, f) => {
                regex::Regex::new(&p, &f).map_err(|e| format!("invalid regular expression /{p}/: {e}"))?;
                Ok(Expr::Regex(Rc::from(p.as_str()), Rc::from(f.as_str())))
            }
            t => Err(format!("unexpected token {t:?}")),
        }
    }
}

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
    Str(Rc<str>),
    Obj(ObjRc),
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_str())
    }
}

pub enum Kind {
    Plain,
    Array(Vec<Value>),
    Func(Rc<FuncDef>, Rc<Scope>),
    Native(NativeFn),
    /// Host object with property hooks (get, set).
    Host(Rc<dyn Fn(&str) -> Option<Value>>, Rc<dyn Fn(&str, Value) -> bool>),
    RegExp(Rc<regex::Regex>),
    /// Milliseconds since 1970 (NaN = invalid date).
    Date(f64),
}

pub struct Obj {
    pub props: Vec<(Rc<str>, Value)>,
    pub kind: Kind,
    pub class: &'static str,
    /// Prototype (objects made by `new F`, `Object.create`).
    pub proto: Option<ObjRc>,
}

impl Obj {
    fn get_own(&self, k: &str) -> Option<Value> {
        self.props.iter().find(|(n, _)| &**n == k).map(|(_, v)| v.clone())
    }
    fn set_own(&mut self, k: &str, v: Value) {
        match self.props.iter_mut().find(|(n, _)| &**n == k) {
            Some(e) => e.1 = v,
            None => self.props.push((Rc::from(k), v)),
        }
    }
}

pub fn new_obj(class: &'static str, kind: Kind) -> Value {
    Value::Obj(Rc::new(RefCell::new(Obj { props: Vec::new(), kind, class, proto: None })))
}

pub fn native(f: impl Fn(&mut Interp, Value, Vec<Value>) -> Result<Value, Value> + 'static) -> Value {
    new_obj("Function", Kind::Native(Rc::new(f)))
}

pub fn num_to_str(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else if n == n.trunc() && n.abs() < 1e21 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(Rc::from(s))
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Undef | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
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
            Value::Str(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    i64::from_str_radix(h, 16).map(|v| v as f64).unwrap_or(f64::NAN)
                } else {
                    t.parse().unwrap_or(f64::NAN)
                }
            }
            Value::Obj(o) => match &o.borrow().kind {
                Kind::Array(a) if a.len() == 1 => a[0].to_num(),
                Kind::Array(a) if a.is_empty() => 0.0,
                Kind::Date(t) => *t,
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
            Value::Str(s) => s.to_string(),
            Value::Obj(o) => {
                let o = o.borrow();
                match &o.kind {
                    Kind::Array(a) => a.iter().map(|v| if matches!(v, Value::Undef | Value::Null) { String::new() } else { v.to_str() }).collect::<Vec<_>>().join(","),
                    Kind::Func(..) | Kind::Native(_) => "function".into(),
                    Kind::RegExp(r) => format!("/{}/{}", r.source, r.flags()),
                    Kind::Date(t) => date::to_string(*t),
                    _ if o.class == "Error" => {
                        let name = o.get_own("name").map(|v| v.to_str()).unwrap_or_else(|| "Error".into());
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

    fn type_of(&self) -> &'static str {
        match self {
            Value::Undef => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Obj(o) => match o.borrow().kind {
                Kind::Func(..) | Kind::Native(_) => "function",
                _ => "object",
            },
        }
    }
}

fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undef, Value::Undef) | (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Obj(x), Value::Obj(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undef | Value::Null, Value::Undef | Value::Null) => true,
        (Value::Undef | Value::Null, _) | (_, Value::Undef | Value::Null) => false,
        (Value::Obj(_), Value::Obj(_)) => strict_eq(a, b),
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Obj(_), _) => loose_eq(&Value::str(&a.to_str()), b),
        (_, Value::Obj(_)) => loose_eq(a, &Value::str(&b.to_str())),
        _ => a.to_num() == b.to_num(),
    }
}

// ---------------------------------------------------------------------------
// Scopes and interpreter

pub struct Scope {
    vars: RefCell<HashMap<Rc<str>, Value>>,
    parent: Option<Rc<Scope>>,
}

impl Scope {
    fn new(parent: Option<Rc<Scope>>) -> Rc<Scope> {
        Rc::new(Scope { vars: RefCell::new(HashMap::new()), parent })
    }
    fn lookup(&self, k: &str) -> Option<Value> {
        if let Some(v) = self.vars.borrow().get(k) {
            return Some(v.clone());
        }
        self.parent.as_ref().and_then(|p| p.lookup(k))
    }
    fn assign(&self, k: &str, v: Value) -> bool {
        if let Some(slot) = self.vars.borrow_mut().get_mut(k) {
            *slot = v;
            return true;
        }
        match &self.parent {
            Some(p) => p.assign(k, v),
            None => false,
        }
    }
    pub fn declare(&self, k: &str, v: Value) {
        self.vars.borrow_mut().insert(Rc::from(k), v);
    }
}

enum Flow {
    Normal,
    Return(Value),
    Break,
    Continue,
}

pub struct Interp {
    pub global: Rc<Scope>,
    steps: u64,
    /// Output of console.println / app.alert.
    pub output: Vec<String>,
    string_proto: ObjRc,
    array_proto: ObjRc,
    number_proto: ObjRc,
    regexp_proto: ObjRc,
    date_proto: ObjRc,
    function_proto: ObjRc,
    object_proto: ObjRc,
    depth: u32,
}

const MAX_STEPS: u64 = 5_000_000;

fn throw_str<T>(s: &str) -> Result<T, Value> {
    Err(Value::str(s))
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

impl Interp {
    pub fn new() -> Interp {
        let mk = || Rc::new(RefCell::new(Obj { props: Vec::new(), kind: Kind::Plain, class: "Object", proto: None }));
        let mut it = Interp {
            global: Scope::new(None),
            steps: 0,
            output: Vec::new(),
            string_proto: mk(),
            array_proto: mk(),
            number_proto: mk(),
            regexp_proto: mk(),
            date_proto: mk(),
            function_proto: mk(),
            object_proto: mk(),
            depth: 0,
        };
        it.install_builtins();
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
    pub fn eval(&mut self, src: &str, this: Value) -> Result<Value, String> {
        let toks = lex(src)?;
        let prog = Parser { t: toks, p: 0 }.program()?;
        self.steps = 0;
        let scope = self.global.clone();
        self.hoist(&prog, &scope);
        let mut last = Value::Undef;
        for s in &prog {
            if let Stmt::Expr(e) = s {
                last = self.expr(e, &scope, &this).map_err(|v| format!("uncaught exception: {}", v.to_str()))?;
                continue;
            }
            match self.stmt(s, &scope, &this).map_err(|v| format!("uncaught exception: {}", v.to_str()))? {
                Flow::Return(v) => return Ok(v),
                _ => {}
            }
        }
        Ok(last)
    }

    fn hoist(&mut self, body: &[Stmt], scope: &Rc<Scope>) {
        for s in body {
            if let Stmt::Func(f) = s {
                if let Some(n) = &f.name {
                    scope.declare(n, new_obj("Function", Kind::Func(f.clone(), scope.clone())));
                }
            }
        }
    }

    fn tick(&mut self) -> Result<(), Value> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return throw_str("script step limit exceeded");
        }
        Ok(())
    }

    fn stmts(&mut self, body: &[Stmt], scope: &Rc<Scope>, this: &Value) -> Result<Flow, Value> {
        for s in body {
            match self.stmt(s, scope, this)? {
                Flow::Normal => {}
                f => return Ok(f),
            }
        }
        Ok(Flow::Normal)
    }

    fn stmt(&mut self, s: &Stmt, scope: &Rc<Scope>, this: &Value) -> Result<Flow, Value> {
        self.tick()?;
        match s {
            Stmt::Empty | Stmt::Func(_) => Ok(Flow::Normal),
            Stmt::Var(decls) => {
                for (n, init) in decls {
                    let v = match init {
                        Some(e) => self.expr(e, scope, this)?,
                        None => scope.lookup(n).unwrap_or(Value::Undef),
                    };
                    scope.declare(n, v);
                }
                Ok(Flow::Normal)
            }
            Stmt::Expr(e) => {
                self.expr(e, scope, this)?;
                Ok(Flow::Normal)
            }
            Stmt::If(c, t, e) => {
                if self.expr(c, scope, this)?.truthy() {
                    self.stmt(t, scope, this)
                } else if let Some(e) = e {
                    self.stmt(e, scope, this)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::Block(b) => self.stmts(b, scope, this),
            Stmt::While(c, body) => {
                while self.expr(c, scope, this)?.truthy() {
                    match self.stmt(body, scope, this)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::DoWhile(body, c) => {
                loop {
                    match self.stmt(body, scope, this)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    if !self.expr(c, scope, this)?.truthy() {
                        break;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::For(init, test, upd, body) => {
                if let Some(i) = init {
                    self.stmt(i, scope, this)?;
                }
                loop {
                    if let Some(t) = test {
                        if !self.expr(t, scope, this)?.truthy() {
                            break;
                        }
                    }
                    match self.stmt(body, scope, this)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    if let Some(u) = upd {
                        self.expr(u, scope, this)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::ForIn(name, obj, body) => {
                let o = self.expr(obj, scope, this)?;
                let keys: Vec<String> = match &o {
                    Value::Obj(o) => {
                        let ob = o.borrow();
                        match &ob.kind {
                            Kind::Array(a) => (0..a.len()).map(|i| i.to_string()).collect(),
                            _ => ob.props.iter().map(|(k, _)| k.to_string()).collect(),
                        }
                    }
                    _ => vec![],
                };
                for k in keys {
                    if !scope.assign(name, Value::str(&k)) {
                        scope.declare(name, Value::str(&k));
                    }
                    match self.stmt(body, scope, this)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Return(e) => Ok(Flow::Return(match e {
                Some(e) => self.expr(e, scope, this)?,
                None => Value::Undef,
            })),
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Throw(e) => Err(self.expr(e, scope, this)?),
            Stmt::Try(b, catch, fin) => {
                let r = self.stmts(b, scope, this);
                let r = match (r, catch) {
                    (Err(exc), Some((name, cb))) => {
                        let cs = Scope::new(Some(scope.clone()));
                        cs.declare(name, exc);
                        self.stmts(cb, &cs, this)
                    }
                    (r, _) => r,
                };
                if let Some(f) = fin {
                    match self.stmts(f, scope, this)? {
                        Flow::Normal => {}
                        flow => return Ok(flow),
                    }
                }
                r
            }
            Stmt::Switch(d, cases) => {
                let v = self.expr(d, scope, this)?;
                let mut matched = None;
                for (i, (t, _)) in cases.iter().enumerate() {
                    if let Some(t) = t {
                        if strict_eq(&v, &self.expr(t, scope, this)?) {
                            matched = Some(i);
                            break;
                        }
                    }
                }
                let start = matched.or_else(|| cases.iter().position(|(t, _)| t.is_none()));
                if let Some(s) = start {
                    for (_, body) in &cases[s..] {
                        match self.stmts(body, scope, this)? {
                            Flow::Break => return Ok(Flow::Normal),
                            Flow::Normal => {}
                            f => return Ok(f),
                        }
                    }
                }
                Ok(Flow::Normal)
            }
        }
    }

    pub fn get(&mut self, o: &Value, key: &str) -> Value {
        match o {
            Value::Str(s) => {
                if key == "length" {
                    return Value::Num(s.chars().count() as f64);
                }
                if let Ok(i) = key.parse::<usize>() {
                    return s.chars().nth(i).map(|c| Value::str(&c.to_string())).unwrap_or(Value::Undef);
                }
                self.string_proto.borrow().get_own(key).unwrap_or(Value::Undef)
            }
            Value::Num(_) => self.number_proto.borrow().get_own(key).unwrap_or(Value::Undef),
            Value::Obj(ob) => {
                let b = ob.borrow();
                match &b.kind {
                    Kind::Array(a) => {
                        if key == "length" {
                            return Value::Num(a.len() as f64);
                        }
                        if let Ok(i) = key.parse::<usize>() {
                            return a.get(i).cloned().unwrap_or(Value::Undef);
                        }
                    }
                    Kind::Host(getter, _) => {
                        if let Some(v) = getter(key) {
                            return v;
                        }
                    }
                    _ => {}
                }
                if let Some(v) = b.get_own(key) {
                    return v;
                }
                // Prototype chain.
                let mut p = b.proto.clone();
                let mut guard = 0;
                while let Some(po) = p {
                    guard += 1;
                    if guard > 100 {
                        break;
                    }
                    let pb = po.borrow();
                    if let Some(v) = pb.get_own(key) {
                        return v;
                    }
                    p = pb.proto.clone();
                }
                let class_proto = match &b.kind {
                    Kind::Array(_) => Some(&self.array_proto),
                    Kind::RegExp(_) => Some(&self.regexp_proto),
                    Kind::Date(_) => Some(&self.date_proto),
                    Kind::Func(..) | Kind::Native(_) => Some(&self.function_proto),
                    _ => None,
                };
                let is_func = matches!(b.kind, Kind::Func(..));
                drop(b);
                if let Some(cp) = class_proto {
                    if let Some(v) = cp.borrow().get_own(key) {
                        return v;
                    }
                }
                if is_func && key == "prototype" {
                    // Created on first use.
                    let proto = new_obj("Object", Kind::Plain);
                    self.put(&proto, "constructor", o.clone());
                    ob.borrow_mut().set_own("prototype", proto.clone());
                    return proto;
                }
                self.object_proto.borrow().get_own(key).unwrap_or(Value::Undef)
            }
            Value::Bool(_) => self.object_proto.borrow().get_own(key).unwrap_or(Value::Undef),
            _ => Value::Undef,
        }
    }

    pub fn put(&mut self, o: &Value, key: &str, v: Value) {
        if let Value::Obj(ob) = o {
            let mut b = ob.borrow_mut();
            match &mut b.kind {
                Kind::Array(a) => {
                    if let Ok(i) = key.parse::<usize>() {
                        if i < 1 << 24 {
                            if i >= a.len() {
                                a.resize(i + 1, Value::Undef);
                            }
                            a[i] = v;
                        }
                        return;
                    }
                    if key == "length" {
                        let n = v.to_num().max(0.0) as usize;
                        a.resize(n.min(1 << 24), Value::Undef);
                        return;
                    }
                }
                Kind::Host(_, setter) => {
                    let setter = setter.clone();
                    drop(b);
                    if setter(key, v.clone()) {
                        return;
                    }
                    ob.borrow_mut().set_own(key, v);
                    return;
                }
                _ => {}
            }
            b.set_own(key, v);
        }
    }

    pub fn call(&mut self, f: &Value, this: Value, args: Vec<Value>) -> Result<Value, Value> {
        let Value::Obj(fo) = f else { return throw_str("not a function") };
        self.depth += 1;
        if self.depth > 200 {
            self.depth -= 1;
            return throw_str("stack overflow");
        }
        let kind = match &fo.borrow().kind {
            Kind::Native(n) => Ok(n.clone()),
            Kind::Func(d, s) => Err((d.clone(), s.clone())),
            _ => {
                self.depth -= 1;
                return throw_str("not a function");
            }
        };
        let r = match kind {
            Ok(n) => n(self, this, args),
            Err((def, closure)) => {
                let scope = Scope::new(Some(closure));
                for (i, p) in def.params.iter().enumerate() {
                    scope.declare(p, args.get(i).cloned().unwrap_or(Value::Undef));
                }
                let arr = new_obj("Arguments", Kind::Array(args));
                scope.declare("arguments", arr);
                self.hoist(&def.body, &scope);
                match self.stmts(&def.body, &scope, &this) {
                    Ok(Flow::Return(v)) => Ok(v),
                    Ok(_) => Ok(Value::Undef),
                    Err(e) => Err(e),
                }
            }
        };
        self.depth -= 1;
        r
    }

    fn ref_assign(&mut self, target: &Expr, v: Value, scope: &Rc<Scope>, this: &Value) -> Result<(), Value> {
        match target {
            Expr::Ident(n) => {
                if !scope.assign(n, v.clone()) {
                    self.global.declare(n, v);
                }
                Ok(())
            }
            Expr::Member(o, k) => {
                let ov = self.expr(o, scope, this)?;
                let kv = self.expr(k, scope, this)?.to_str();
                self.put(&ov, &kv, v);
                Ok(())
            }
            _ => throw_str("invalid assignment target"),
        }
    }

    fn arith(op: &str, a: &Value, b: &Value) -> Value {
        if op == "+" {
            let prim = |v: &Value| match v {
                Value::Obj(_) => Value::str(&v.to_str()),
                o => o.clone(),
            };
            let (a, b) = (prim(a), prim(b));
            if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
                return Value::str(&(a.to_str() + &b.to_str()));
            }
            return Value::Num(a.to_num() + b.to_num());
        }
        let (x, y) = (a.to_num(), b.to_num());
        let i = |v: f64| if v.is_finite() { v as i64 as i32 } else { 0 };
        Value::Num(match op {
            "-" => x - y,
            "*" => x * y,
            "/" => x / y,
            "%" => x % y,
            "&" => (i(x) & i(y)) as f64,
            "|" => (i(x) | i(y)) as f64,
            "^" => (i(x) ^ i(y)) as f64,
            "<<" => (i(x).wrapping_shl(i(y) as u32 & 31)) as f64,
            ">>" => (i(x) >> (i(y) as u32 & 31)) as f64,
            ">>>" => ((i(x) as u32) >> (i(y) as u32 & 31)) as f64,
            _ => f64::NAN,
        })
    }

    fn compare(op: &str, a: &Value, b: &Value) -> bool {
        if let (Value::Str(x), Value::Str(y)) = (a, b) {
            return match op {
                "<" => x < y,
                ">" => x > y,
                "<=" => x <= y,
                _ => x >= y,
            };
        }
        let (x, y) = (a.to_num(), b.to_num());
        match op {
            "<" => x < y,
            ">" => x > y,
            "<=" => x <= y,
            _ => x >= y,
        }
    }

    fn expr(&mut self, e: &Expr, scope: &Rc<Scope>, this: &Value) -> Result<Value, Value> {
        self.tick()?;
        Ok(match e {
            Expr::Num(n) => Value::Num(*n),
            Expr::Str(s) => Value::Str(s.clone()),
            Expr::Bool(b) => Value::Bool(*b),
            Expr::Null => Value::Null,
            Expr::Undef => Value::Undef,
            Expr::Regex(p, f) => match regex::Regex::new(p, f) {
                Ok(r) => self.make_regexp(r),
                Err(e) => return Err(Value::str(&format!("SyntaxError: {e}"))),
            },
            Expr::This => this.clone(),
            Expr::Ident(n) => match scope.lookup(n) {
                Some(v) => v,
                None => return Err(Value::str(&format!("ReferenceError: {n} is not defined"))),
            },
            Expr::Array(items) => {
                let mut v = Vec::with_capacity(items.len());
                for i in items {
                    v.push(self.expr(i, scope, this)?);
                }
                new_obj("Array", Kind::Array(v))
            }
            Expr::Object(props) => {
                let o = new_obj("Object", Kind::Plain);
                for (k, ve) in props {
                    let v = self.expr(ve, scope, this)?;
                    self.put(&o, k, v);
                }
                o
            }
            Expr::Func(def) => {
                let f = new_obj("Function", Kind::Func(def.clone(), scope.clone()));
                if let Some(n) = &def.name {
                    // Named function expressions can refer to themselves.
                    let s = Scope::new(Some(scope.clone()));
                    s.declare(n, f.clone());
                    if let Value::Obj(o) = &f {
                        o.borrow_mut().kind = Kind::Func(def.clone(), s);
                    }
                }
                f
            }
            Expr::Unary(op, a) => {
                if *op == "typeof" {
                    if let Expr::Ident(n) = &**a {
                        return Ok(Value::str(scope.lookup(n).map(|v| v.type_of()).unwrap_or("undefined")));
                    }
                    let v = self.expr(a, scope, this)?;
                    return Ok(Value::str(v.type_of()));
                }
                if *op == "delete" {
                    if let Expr::Member(o, k) = &**a {
                        let ov = self.expr(o, scope, this)?;
                        let kv = self.expr(k, scope, this)?.to_str();
                        if let Value::Obj(ob) = ov {
                            ob.borrow_mut().props.retain(|(n, _)| **n != *kv);
                        }
                    }
                    return Ok(Value::Bool(true));
                }
                let v = self.expr(a, scope, this)?;
                match *op {
                    "!" => Value::Bool(!v.truthy()),
                    "-" => Value::Num(-v.to_num()),
                    "+" => Value::Num(v.to_num()),
                    "~" => Value::Num(!(v.to_num() as i64 as i32) as f64),
                    _ => Value::Undef,
                }
            }
            Expr::Update(op, prefix, target) => {
                let old = self.expr(target, scope, this)?.to_num();
                let new = if *op == "++" { old + 1.0 } else { old - 1.0 };
                self.ref_assign(target, Value::Num(new), scope, this)?;
                Value::Num(if *prefix { new } else { old })
            }
            Expr::Binary(op, a, b) => {
                match *op {
                    "&&" => {
                        let av = self.expr(a, scope, this)?;
                        return if av.truthy() { self.expr(b, scope, this) } else { Ok(av) };
                    }
                    "||" => {
                        let av = self.expr(a, scope, this)?;
                        return if av.truthy() { Ok(av) } else { self.expr(b, scope, this) };
                    }
                    _ => {}
                }
                let av = self.expr(a, scope, this)?;
                let bv = self.expr(b, scope, this)?;
                match *op {
                    "==" => Value::Bool(loose_eq(&av, &bv)),
                    "!=" => Value::Bool(!loose_eq(&av, &bv)),
                    "===" => Value::Bool(strict_eq(&av, &bv)),
                    "!==" => Value::Bool(!strict_eq(&av, &bv)),
                    "<" | ">" | "<=" | ">=" => Value::Bool(Self::compare(op, &av, &bv)),
                    "in" => {
                        let k = av.to_str();
                        Value::Bool(!matches!(self.get(&bv, &k), Value::Undef))
                    }
                    "instanceof" => Value::Bool(match (&av, &bv) {
                        (Value::Obj(o), Value::Obj(c)) => {
                            let cls = c.borrow().get_own("__class").map(|v| v.to_str());
                            match cls {
                                Some(cls) => o.borrow().class == cls.as_str() || (cls == "Object"),
                                None => {
                                    let proto = self.get(&bv, "prototype");
                                    let mut p = o.borrow().proto.clone();
                                    let mut found = false;
                                    while let Some(po) = p {
                                        if let Value::Obj(pr) = &proto {
                                            if Rc::ptr_eq(&po, pr) {
                                                found = true;
                                                break;
                                            }
                                        }
                                        p = po.borrow().proto.clone();
                                    }
                                    found
                                }
                            }
                        }
                        _ => false,
                    }),
                    op => Self::arith(op, &av, &bv),
                }
            }
            Expr::Assign(op, target, val) => {
                let v = self.expr(val, scope, this)?;
                let v = if *op == "=" {
                    v
                } else {
                    let old = self.expr(target, scope, this)?;
                    Self::arith(&op[..op.len() - 1], &old, &v)
                };
                self.ref_assign(target, v.clone(), scope, this)?;
                v
            }
            Expr::Cond(c, a, b) => {
                if self.expr(c, scope, this)?.truthy() {
                    self.expr(a, scope, this)?
                } else {
                    self.expr(b, scope, this)?
                }
            }
            Expr::Seq(v) => {
                let mut last = Value::Undef;
                for x in v {
                    last = self.expr(x, scope, this)?;
                }
                last
            }
            Expr::Member(o, k) => {
                let ov = self.expr(o, scope, this)?;
                if matches!(ov, Value::Undef | Value::Null) {
                    return Err(Value::str(&format!("TypeError: cannot read property of {}", ov.to_str())));
                }
                let kv = self.expr(k, scope, this)?.to_str();
                self.get(&ov, &kv)
            }
            Expr::Call(callee, args) => {
                let (f, this_v) = match &**callee {
                    Expr::Member(o, k) => {
                        let ov = self.expr(o, scope, this)?;
                        if matches!(ov, Value::Undef | Value::Null) {
                            return Err(Value::str("TypeError: cannot call method of undefined"));
                        }
                        let kv = self.expr(k, scope, this)?.to_str();
                        (self.get(&ov, &kv), ov)
                    }
                    other => (self.expr(other, scope, this)?, Value::Undef),
                };
                let mut av = Vec::with_capacity(args.len());
                for a in args {
                    av.push(self.expr(a, scope, this)?);
                }
                if !matches!(f, Value::Obj(_)) {
                    return Err(Value::str("TypeError: not a function"));
                }
                self.call(&f, this_v, av)?
            }
            Expr::New(callee, args) => {
                let f = self.expr(callee, scope, this)?;
                let mut av = Vec::new();
                for a in args {
                    av.push(self.expr(a, scope, this)?);
                }
                let o = new_obj("Object", Kind::Plain);
                let is_func = matches!(&f, Value::Obj(fo) if matches!(fo.borrow().kind, Kind::Func(..)));
                if is_func {
                    if let (Value::Obj(ob), Value::Obj(p)) = (&o, self.get(&f, "prototype")) {
                        ob.borrow_mut().proto = Some(p);
                    }
                }
                let r = self.call(&f, o.clone(), av)?;
                if matches!(r, Value::Obj(_)) {
                    r
                } else {
                    o
                }
            }
        })
    }

    // -----------------------------------------------------------------
    // Built-ins

    fn install_builtins(&mut self) {
        let g = self.global.clone();
        let math = new_obj("Math", Kind::Plain);
        let m1 = |f: fn(f64) -> f64| native(move |_, _, a| Ok(Value::Num(f(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN)))));
        for (n, f) in [
            ("abs", f64::abs as fn(f64) -> f64),
            ("floor", f64::floor),
            ("ceil", f64::ceil),
            ("sqrt", f64::sqrt),
            ("sin", f64::sin),
            ("cos", f64::cos),
            ("tan", f64::tan),
            ("atan", f64::atan),
            ("exp", f64::exp),
            ("log", f64::ln),
        ] {
            self.put(&math, n, m1(f));
        }
        self.put(&math, "round", native(|_, _, a| Ok(Value::Num((a.first().map(|v| v.to_num()).unwrap_or(f64::NAN) + 0.5).floor()))));
        self.put(&math, "pow", native(|_, _, a| Ok(Value::Num(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN).powf(a.get(1).map(|v| v.to_num()).unwrap_or(f64::NAN))))));
        self.put(&math, "min", native(|_, _, a| Ok(Value::Num(a.iter().map(|v| v.to_num()).fold(f64::INFINITY, f64::min)))));
        self.put(&math, "max", native(|_, _, a| Ok(Value::Num(a.iter().map(|v| v.to_num()).fold(f64::NEG_INFINITY, f64::max)))));
        self.put(&math, "PI", Value::Num(std::f64::consts::PI));
        self.put(&math, "E", Value::Num(std::f64::consts::E));
        g.declare("Math", math);
        g.declare("NaN", Value::Num(f64::NAN));
        g.declare("Infinity", Value::Num(f64::INFINITY));
        g.declare("isNaN", native(|_, _, a| Ok(Value::Bool(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN).is_nan()))));
        g.declare("isFinite", native(|_, _, a| Ok(Value::Bool(a.first().map(|v| v.to_num()).unwrap_or(f64::NAN).is_finite()))));
        g.declare(
            "parseFloat",
            native(|_, _, a| {
                let s = a.first().map(|v| v.to_str()).unwrap_or_default();
                let t = s.trim_start();
                let end = t
                    .char_indices()
                    .take_while(|&(i, c)| c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0) || c == 'e' || c == 'E')
                    .map(|(i, c)| i + c.len_utf8())
                    .last()
                    .unwrap_or(0);
                let mut e = end;
                while e > 0 {
                    if let Ok(v) = t[..e].parse::<f64>() {
                        return Ok(Value::Num(v));
                    }
                    e -= 1;
                }
                Ok(Value::Num(f64::NAN))
            }),
        );
        g.declare(
            "parseInt",
            native(|_, _, a| {
                let s = a.first().map(|v| v.to_str()).unwrap_or_default();
                let radix = a.get(1).map(|v| v.to_num() as u32).filter(|r| (2..=36).contains(r)).unwrap_or(10);
                let t = s.trim();
                let (neg, t) = match t.strip_prefix('-') {
                    Some(r) => (true, r),
                    None => (false, t.strip_prefix('+').unwrap_or(t)),
                };
                let (radix, t) = if radix == 10 || radix == 16 {
                    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                        Some(r) => (16, r),
                        None => (radix, t),
                    }
                } else {
                    (radix, t)
                };
                let digits: String = t.chars().take_while(|c| c.is_digit(radix)).collect();
                if digits.is_empty() {
                    return Ok(Value::Num(f64::NAN));
                }
                let v = i64::from_str_radix(&digits, radix).map(|v| v as f64).unwrap_or(f64::NAN);
                Ok(Value::Num(if neg { -v } else { v }))
            }),
        );
        g.declare("String", native(|_, _, a| Ok(Value::str(&a.first().map(|v| v.to_str()).unwrap_or_default()))));
        g.declare("Number", native(|_, _, a| Ok(Value::Num(a.first().map(|v| v.to_num()).unwrap_or(0.0)))));
        g.declare("Boolean", native(|_, _, a| Ok(Value::Bool(a.first().map(|v| v.truthy()).unwrap_or(false)))));
        let array_ctor = native(|_, _, a| {
            if a.len() == 1 {
                if let Value::Num(n) = a[0] {
                    return Ok(new_obj("Array", Kind::Array(vec![Value::Undef; (n.max(0.0) as usize).min(1 << 20)])));
                }
            }
            Ok(new_obj("Array", Kind::Array(a)))
        });
        self.put(&array_ctor, "__class", Value::str("Array"));
        g.declare("Array", array_ctor);
        g.declare("Object", native(|_, _, _| Ok(new_obj("Object", Kind::Plain))));
        g.declare("Error", native(|it, _, a| {
            let e = new_obj("Error", Kind::Plain);
            it.put(&e, "message", a.first().cloned().unwrap_or(Value::str("")));
            Ok(e)
        }));

        // String.prototype
        let sp = Value::Obj(self.string_proto.clone());
        let s_of = |this: &Value| this.to_str();
        self.put(&sp, "charAt", native(move |_, t, a| {
            let i = a.first().map(|v| v.to_num()).unwrap_or(0.0) as usize;
            Ok(Value::str(&s_of(&t).chars().nth(i).map(|c| c.to_string()).unwrap_or_default()))
        }));
        self.put(&sp, "charCodeAt", native(|_, t, a| {
            let i = a.first().map(|v| v.to_num()).unwrap_or(0.0) as usize;
            Ok(Value::Num(t.to_str().chars().nth(i).map(|c| c as u32 as f64).unwrap_or(f64::NAN)))
        }));
        self.put(&sp, "indexOf", native(|_, t, a| {
            let s = t.to_str();
            let n = a.first().map(|v| v.to_str()).unwrap_or_default();
            Ok(Value::Num(s.find(&n).map(|b| s[..b].chars().count() as f64).unwrap_or(-1.0)))
        }));
        self.put(&sp, "lastIndexOf", native(|_, t, a| {
            let s = t.to_str();
            let n = a.first().map(|v| v.to_str()).unwrap_or_default();
            Ok(Value::Num(s.rfind(&n).map(|b| s[..b].chars().count() as f64).unwrap_or(-1.0)))
        }));
        fn slice_idx(len: usize, v: Option<&Value>, def: usize) -> usize {
            match v {
                None | Some(Value::Undef) => def,
                Some(v) => {
                    let n = v.to_num();
                    if n.is_nan() {
                        0
                    } else if n < 0.0 {
                        (len as f64 + n).max(0.0) as usize
                    } else {
                        (n as usize).min(len)
                    }
                }
            }
        }
        self.put(&sp, "slice", native(|_, t, a| {
            let c: Vec<char> = t.to_str().chars().collect();
            let s = slice_idx(c.len(), a.first(), 0);
            let e = slice_idx(c.len(), a.get(1), c.len());
            Ok(Value::str(&c[s.min(e)..e].iter().collect::<String>()))
        }));
        self.put(&sp, "substring", native(|_, t, a| {
            let c: Vec<char> = t.to_str().chars().collect();
            let clamp = |v: Option<&Value>, d: usize| match v {
                None | Some(Value::Undef) => d,
                Some(v) => (v.to_num().max(0.0) as usize).min(c.len()),
            };
            let (mut s, mut e) = (clamp(a.first(), 0), clamp(a.get(1), c.len()));
            if s > e {
                std::mem::swap(&mut s, &mut e);
            }
            Ok(Value::str(&c[s..e].iter().collect::<String>()))
        }));
        self.put(&sp, "substr", native(|_, t, a| {
            let c: Vec<char> = t.to_str().chars().collect();
            let s = slice_idx(c.len(), a.first(), 0);
            let n = a.get(1).map(|v| v.to_num().max(0.0) as usize).unwrap_or(c.len());
            let e = (s + n).min(c.len());
            Ok(Value::str(&c[s..e].iter().collect::<String>()))
        }));
        self.put(&sp, "toUpperCase", native(|_, t, _| Ok(Value::str(&t.to_str().to_uppercase()))));
        self.put(&sp, "toLowerCase", native(|_, t, _| Ok(Value::str(&t.to_str().to_lowercase()))));
        self.put(&sp, "trim", native(|_, t, _| Ok(Value::str(t.to_str().trim()))));
        self.put(&sp, "split", native(|_, t, a| {
            let s = t.to_str();
            let parts: Vec<Value> = match a.first() {
                None | Some(Value::Undef) => vec![Value::str(&s)],
                Some(sep) => {
                    let sep = sep.to_str();
                    if sep.is_empty() {
                        s.chars().map(|c| Value::str(&c.to_string())).collect()
                    } else {
                        s.split(sep.as_str()).map(Value::str).collect()
                    }
                }
            };
            Ok(new_obj("Array", Kind::Array(parts)))
        }));
        self.put(&sp, "replace", native(|it, t, a| {
            let s = t.to_str();
            let pat = a.first().map(|v| v.to_str()).unwrap_or_default();
            let Some(pos) = s.find(&pat) else { return Ok(Value::str(&s)) };
            let rep = match a.get(1) {
                Some(f @ Value::Obj(_)) => it.call(f, Value::Undef, vec![Value::str(&pat)])?.to_str(),
                Some(v) => v.to_str(),
                None => "undefined".into(),
            };
            Ok(Value::str(&format!("{}{}{}", &s[..pos], rep, &s[pos + pat.len()..])))
        }));
        self.put(&sp, "concat", native(|_, t, a| Ok(Value::str(&(t.to_str() + &a.iter().map(|v| v.to_str()).collect::<String>())))));
        self.put(&sp, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));

        // Number.prototype
        let np = Value::Obj(self.number_proto.clone());
        self.put(&np, "toFixed", native(|_, t, a| {
            let d = a.first().map(|v| v.to_num().clamp(0.0, 20.0) as usize).unwrap_or(0);
            Ok(Value::str(&format!("{:.*}", d, t.to_num())))
        }));
        self.put(&np, "toString", native(|_, t, a| {
            let r = a.first().map(|v| v.to_num() as u32).unwrap_or(10);
            if r == 10 || !(2..=36).contains(&r) {
                return Ok(Value::str(&t.to_str()));
            }
            let mut n = t.to_num().trunc() as i64;
            let neg = n < 0;
            n = n.abs();
            let mut s = Vec::new();
            loop {
                s.push(std::char::from_digit((n % r as i64) as u32, r).unwrap());
                n /= r as i64;
                if n == 0 {
                    break;
                }
            }
            if neg {
                s.push('-');
            }
            Ok(Value::str(&s.iter().rev().collect::<String>()))
        }));

        // Array.prototype
        let ap = Value::Obj(self.array_proto.clone());
        let with_arr = |t: &Value, f: &mut dyn FnMut(&mut Vec<Value>) -> Value| -> Value {
            if let Value::Obj(o) = t {
                if let Kind::Array(a) = &mut o.borrow_mut().kind {
                    return f(a);
                }
            }
            Value::Undef
        };
        self.put(&ap, "push", native(move |_, t, a| Ok(with_arr(&t, &mut |arr| {
            arr.extend(a.iter().cloned());
            Value::Num(arr.len() as f64)
        }))));
        self.put(&ap, "pop", native(move |_, t, _| Ok(with_arr(&t, &mut |arr| arr.pop().unwrap_or(Value::Undef)))));
        self.put(&ap, "shift", native(move |_, t, _| Ok(with_arr(&t, &mut |arr| if arr.is_empty() { Value::Undef } else { arr.remove(0) }))));
        self.put(&ap, "join", native(move |_, t, a| {
            let sep = a.first().filter(|v| !matches!(v, Value::Undef)).map(|v| v.to_str()).unwrap_or_else(|| ",".into());
            Ok(with_arr(&t, &mut |arr| Value::str(&arr.iter().map(|v| if matches!(v, Value::Undef | Value::Null) { String::new() } else { v.to_str() }).collect::<Vec<_>>().join(&sep))))
        }));
        self.put(&ap, "indexOf", native(move |_, t, a| {
            let x = a.first().cloned().unwrap_or(Value::Undef);
            Ok(with_arr(&t, &mut |arr| Value::Num(arr.iter().position(|v| strict_eq(v, &x)).map(|i| i as f64).unwrap_or(-1.0))))
        }));
        self.put(&ap, "slice", native(move |_, t, a| {
            let mut out = Vec::new();
            with_arr(&t, &mut |arr| {
                let s = slice_idx(arr.len(), a.first(), 0);
                let e = slice_idx(arr.len(), a.get(1), arr.len());
                out = arr[s.min(e)..e].to_vec();
                Value::Undef
            });
            Ok(new_obj("Array", Kind::Array(out)))
        }));
        self.put(&ap, "concat", native(move |_, t, a| {
            let mut out = Vec::new();
            with_arr(&t, &mut |arr| {
                out = arr.clone();
                Value::Undef
            });
            for v in a {
                let mut added = false;
                if let Value::Obj(o) = &v {
                    if let Kind::Array(x) = &o.borrow().kind {
                        out.extend(x.iter().cloned());
                        added = true;
                    }
                }
                if !added {
                    out.push(v);
                }
            }
            Ok(new_obj("Array", Kind::Array(out)))
        }));
        self.put(&ap, "reverse", native(move |_, t, _| {
            with_arr(&t, &mut |arr| {
                arr.reverse();
                Value::Undef
            });
            Ok(t)
        }));
        self.put(&ap, "toString", native(|_, t, _| Ok(Value::str(&t.to_str()))));

        let console = new_obj("console", Kind::Plain);
        self.put(&console, "println", native(|it, _, a| {
            it.output.push(a.iter().map(|v| v.to_str()).collect::<Vec<_>>().join(" "));
            Ok(Value::Undef)
        }));
        self.put(&console, "log", native(|it, _, a| {
            it.output.push(a.iter().map(|v| v.to_str()).collect::<Vec<_>>().join(" "));
            Ok(Value::Undef)
        }));
        g.declare("console", console);
        self.install_more();
    }

    /// A RegExp object for a compiled expression.
    pub fn make_regexp(&mut self, r: regex::Regex) -> Value {
        let (src, g, i, m) = (r.source.clone(), r.global, r.ignore_case, r.multiline);
        let o = new_obj("RegExp", Kind::RegExp(Rc::new(r)));
        self.put(&o, "source", Value::str(&src));
        self.put(&o, "global", Value::Bool(g));
        self.put(&o, "ignoreCase", Value::Bool(i));
        self.put(&o, "multiline", Value::Bool(m));
        self.put(&o, "lastIndex", Value::Num(0.0));
        o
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
        assert_eq!(run("switch (3) { case 1: 'a'; break; case 3: 'c'; break; default: 'z'; }"), "undefined");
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
}
