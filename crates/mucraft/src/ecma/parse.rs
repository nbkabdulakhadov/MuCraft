//! Scripts as trees (ECMAScript 2024).

use super::value::{key, Key, Str};
use crate::js::bigint::BigInt;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Ushr,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    Seq,
    Sne,
    In,
    InstanceOf,
}

/// Those that do not always look at the right side.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Log {
    And,
    Or,
    Nullish,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Un {
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Void,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum How {
    Set,
    Bin(Bin),
    Log(Log),
}

pub enum Name {
    Key(Key),
    Made(Ex),
    Private(Key),
}

pub enum Prop {
    Value(Name, Ex),
    Get(Name, Rc<Func>),
    Set(Name, Rc<Func>),
    Spread(Ex),
    /// `{a = 1}`, which is only good as a pattern.
    Cover(Key, Ex),
}

pub enum Ex {
    Num(f64),
    Str(Str),
    Big(Rc<BigInt>),
    Bool(bool),
    Null,
    Regex(Str, Str),
    Id(Key),
    This,
    NewTarget,
    Meta,
    Template(Vec<Str>, Vec<Ex>),
    /// The function, the texts as they mean and as they are written.
    Tagged(Box<Ex>, Vec<Option<Str>>, Vec<Str>, Vec<Ex>),
    Array(Vec<Ex>),
    Object(Vec<Prop>),
    Func(Rc<Func>),
    Class(Box<Class>),
    Un(Un, Box<Ex>),
    /// Up or down, before or after.
    Step(bool, bool, Box<Ex>),
    Bin(Bin, Box<Ex>, Box<Ex>),
    Log(Log, Box<Ex>, Box<Ex>),
    Assign(How, Box<Pat>, Box<Ex>),
    Cond(Box<Ex>, Box<Ex>, Box<Ex>),
    Call(Box<Ex>, Vec<Ex>, bool),
    New(Box<Ex>, Vec<Ex>),
    Dot(Box<Ex>, Key, bool),
    At(Box<Ex>, Box<Ex>, bool),
    Private(Box<Ex>, Key, bool),
    HasPrivate(Key, Box<Ex>),
    /// All of an optional chain.
    Chain(Box<Ex>),
    SuperDot(Key),
    SuperAt(Box<Ex>),
    SuperCall(Vec<Ex>),
    Seq(Vec<Ex>),
    Yield(Option<Box<Ex>>, bool),
    Await(Box<Ex>),
    Import(Box<Ex>),
    Spread(Box<Ex>),
    Hole,
    Paren(Box<Ex>),
}

pub enum Pat {
    Id(Key),
    /// Something else that takes a value: `a.b`.
    To(Ex),
    Array(Vec<Option<(Pat, Option<Ex>)>>, Option<Box<Pat>>),
    Object(Vec<(Name, Pat, Option<Ex>)>, Option<Box<Pat>>),
}

impl Pat {
    pub fn names(&self, out: &mut Vec<Key>) {
        match self {
            Pat::Id(k) => out.push(*k),
            Pat::To(_) => {}
            Pat::Array(l, r) => {
                l.iter().flatten().for_each(|p| p.0.names(out));
                r.iter().for_each(|p| p.names(out));
            }
            Pat::Object(l, r) => {
                l.iter().for_each(|p| p.1.names(out));
                r.iter().for_each(|p| p.names(out));
            }
        }
    }
}

#[derive(Default)]
pub struct Func {
    pub name: Option<Key>,
    pub params: Vec<(Pat, Option<Ex>)>,
    pub rest: Option<Pat>,
    pub body: Vec<St>,
    /// Names of `var`, and of what is declared at the top of the body.
    pub vars: Vec<Key>,
    pub decls: Vec<(Key, Decl)>,
    pub arrow: bool,
    pub is_async: bool,
    pub generator: bool,
    pub method: bool,
    pub strict: bool,
    /// A name of its own, which only the function sees.
    pub own_name: bool,
    pub class: Option<Ctor>,
    /// Where it stands in the source.
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Ctor {
    Base,
    Derived,
}

pub struct Class {
    pub name: Option<Key>,
    pub parent: Option<Ex>,
    pub ctor: Option<Rc<Func>>,
    pub members: Vec<Member>,
    pub from: usize,
    pub to: usize,
}

pub struct Member {
    pub fixed: bool,
    pub name: Name,
    pub what: What,
}

pub enum What {
    Method(Rc<Func>),
    Get(Rc<Func>),
    Set(Rc<Func>),
    /// The value is what the function answers.
    Field(Option<Rc<Func>>),
    Block(Rc<Func>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Decl {
    Var,
    Let,
    Const,
    Class,
    Func,
}

pub struct Block {
    pub decls: Vec<(Key, Decl)>,
    pub body: Vec<St>,
}

pub enum Head {
    Decl(Decl, Pat),
    To(Pat),
}

pub struct St {
    pub at: u32,
    pub kind: Kind,
}

pub enum Kind {
    Empty,
    Var(Decl, Vec<(Pat, Option<Ex>)>),
    Func(Rc<Func>),
    Class(Class),
    Ex(Ex),
    If(Ex, Box<St>, Option<Box<St>>),
    For(Option<Box<St>>, Option<Ex>, Option<Ex>, Box<St>),
    ForIn(Head, Ex, Box<St>),
    /// With `await` or without.
    ForOf(Head, Ex, Box<St>, bool),
    While(Ex, Box<St>),
    Do(Box<St>, Ex),
    Return(Option<Ex>),
    Break(Option<Key>),
    Continue(Option<Key>),
    Throw(Ex),
    Try(Block, Option<(Option<Pat>, Block)>, Option<Rc<Block>>),
    Switch(Ex, Vec<(Key, Decl)>, Vec<(Option<Ex>, Vec<St>)>),
    Block(Block),
    Label(Key, Box<St>),
    With(Ex, Box<St>),
    /// From where, and what: the name there (none for all) and here.
    Import(Str, Vec<(Option<Key>, Key)>),
    /// The names here and outside.
    Export(Vec<(Key, Key)>),
    /// From where: the name there (none for all) and outside (none: each
    /// by its own).
    ExportFrom(Str, Vec<(Option<Key>, Option<Key>)>),
    ExportDefault(Ex),
}

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    End,
    /// A name, and whether it is written with escapes.
    Id(Key, bool),
    Private(Key),
    Num(f64),
    Big(Rc<BigInt>),
    Str(Str),
    Template,
    P(u32),
}

/// A sign as a number.
const fn p(s: &str) -> u32 {
    let (b, mut i, mut v) = (s.as_bytes(), 0, 0);
    while i < b.len() {
        v = v << 8 | b[i] as u32;
        i += 1;
    }
    v
}

/// What a script is wrong about, and in which line.
#[derive(Debug)]
pub struct Wrong(pub String, pub u32);

type R<T> = Result<T, Wrong>;

struct Scope {
    decls: Vec<(Key, Decl)>,
    /// Of a function: where `var` goes.
    vars: Option<Vec<Key>>,
}

pub struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    /// The token that comes next, where it begins and where it ends.
    tok: Tok,
    from: usize,
    to: usize,
    last: usize,
    /// It begins a line.
    fresh: bool,
    scopes: Vec<Scope>,
    is_async: bool,
    generator: bool,
    strict: bool,
    module: bool,
    /// `in` ends an expression, as at the head of a loop.
    no_in: bool,
    depth: u32,
}

pub fn is_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '$' || c == '_' || !c.is_ascii() && c.is_alphabetic()
}

fn is_part(c: char) -> bool {
    is_start(c) || c.is_ascii_digit() || !c.is_ascii() && (c.is_alphanumeric() || matches!(c, '\u{200C}' | '\u{200D}' | '\u{300}'..='\u{36F}'))
}

/// Words that are no names.
fn reserved(k: Key) -> bool {
    (key::K_BREAK.raw()..=key::K_WITH.raw()).contains(&k.raw()) || k == key::K_ENUM || k == key::THIS || k == key::RETURN || k == key::THROW || k == key::DEFAULT
}

/// The whole of a script.
pub fn script(text: &str, module: bool) -> R<Func> {
    let mut q = Parser { s: text.as_bytes(), text, tok: Tok::End, from: 0, to: 0, last: 0, fresh: true, scopes: vec![Scope { decls: Vec::new(), vars: Some(Vec::new()) }], is_async: module, generator: false, strict: module, module, no_in: false, depth: 0 };
    if text.starts_with("#!") {
        q.to = text.find('\n').unwrap_or(text.len());
    }
    q.next()?;
    q.strict |= q.directives();
    let mut body = Vec::new();
    while q.tok != Tok::End {
        body.push(q.statement(true)?);
    }
    let s = q.scopes.pop().unwrap_or(Scope { decls: Vec::new(), vars: None });
    Ok(Func { body, vars: s.vars.unwrap_or_default(), decls: s.decls, strict: q.strict, is_async: module, to: text.len(), ..Func::default() })
}

/// A function of the texts of its parameters and its body.
pub fn function(params: &str, body: &str, kind: &str) -> R<Func> {
    let text = format!("({kind} anonymous({params}\n) {{\n{body}\n}})");
    let f = script(&text, false)?;
    match f.body.into_iter().next().map(|s| s.kind) {
        Some(Kind::Ex(Ex::Paren(e))) => match *e {
            Ex::Func(f) => Rc::try_unwrap(f).map_err(|_| Wrong("this is no function".into(), 1)),
            _ => Err(Wrong("this is no function".into(), 1)),
        },
        _ => Err(Wrong("this is no function".into(), 1)),
    }
}

/// The line of a place in a text, from 1.
pub fn line_of(s: &[u8], at: usize) -> u32 {
    s[..at.min(s.len())].iter().filter(|b| **b == b'\n').count() as u32 + 1
}

impl<'a> Parser<'a> {
    fn fail<T>(&self, why: impl Into<String>) -> R<T> {
        Err(Wrong(why.into(), line_of(self.s, self.from)))
    }

    fn odd<T>(&self) -> R<T> {
        let what = match &self.tok {
            Tok::End => "the end".to_string(),
            _ => format!("'{}'", self.text.get(self.from..self.to.min(self.from + 30)).unwrap_or("?")),
        };
        self.fail(format!("unexpected {what}"))
    }

    // -- Tokens

    fn peek(&self, i: usize) -> u8 {
        self.s.get(i).copied().unwrap_or(0)
    }

    fn char_at(&self, i: usize) -> Option<char> {
        let b = self.peek(i);
        if b < 128 { (i < self.s.len()).then_some(b as char) } else { self.text.get(i..).and_then(|s| s.chars().next()) }
    }

    fn next(&mut self) -> R<()> {
        self.last = self.to;
        let mut i = self.to;
        self.fresh = self.last == 0;
        loop {
            match self.peek(i) {
                b'\n' | b'\r' => {
                    self.fresh = true;
                    i += 1;
                }
                b' ' | b'\t' | 0x0B | 0x0C => i += 1,
                b'/' if self.peek(i + 1) == b'/' => i = self.line_end(i),
                b'/' if self.peek(i + 1) == b'*' => {
                    let e = self.text.as_bytes()[i + 2..].windows(2).position(|w| w == b"*/").map(|n| i + 4 + n);
                    let Some(e) = e else {
                        self.from = i;
                        return self.fail("a comment does not end");
                    };
                    self.fresh |= self.s[i..e].contains(&b'\n');
                    i = e;
                }
                b'<' if !self.module && self.s[i..].starts_with(b"<!--") => i = self.line_end(i),
                b'-' if !self.module && self.fresh && self.s[i..].starts_with(b"-->") => i = self.line_end(i),
                b if b >= 128 => match self.char_at(i) {
                    Some(c) if super::value::is_space(c) => {
                        self.fresh |= matches!(c, '\u{2028}' | '\u{2029}');
                        i += c.len_utf8();
                    }
                    _ => break,
                },
                _ => break,
            }
        }
        self.from = i;
        if i >= self.s.len() {
            (self.tok, self.to) = (Tok::End, i);
            return Ok(());
        }
        let c = self.char_at(i).unwrap_or(' ');
        if is_start(c) || c == '\\' {
            let (k, e) = self.name(i)?;
            self.tok = Tok::Id(k, e);
            return Ok(());
        }
        if c.is_ascii_digit() || c == '.' && self.peek(i + 1).is_ascii_digit() {
            return self.number(i);
        }
        match c {
            '"' | '\'' => return self.string(i),
            '`' => {
                (self.tok, self.to) = (Tok::Template, i + 1);
                return Ok(());
            }
            '#' => {
                let (k, _) = self.name(i + 1)?;
                self.tok = Tok::Private(k);
                return Ok(());
            }
            _ => {}
        }
        const SIGNS: [&[&str]; 4] = [&[">>>="], &["===", "!==", "**=", "<<=", ">>=", ">>>", "...", "&&=", "||=", "??="], &["=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "**"], &["{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "?", ":", "=", ".", "@"]];
        for l in SIGNS {
            for t in l {
                if self.s[i..].starts_with(t.as_bytes()) && !(*t == "?." && self.peek(i + 2).is_ascii_digit()) {
                    (self.tok, self.to) = (Tok::P(p(t)), i + t.len());
                    return Ok(());
                }
            }
        }
        self.to = i + c.len_utf8();
        self.fail(format!("unexpected '{c}'"))
    }

    fn line_end(&self, i: usize) -> usize {
        let mut i = i;
        while i < self.s.len() && !matches!(self.s[i], b'\n' | b'\r') && !(self.s[i] == 0xE2 && matches!(self.s.get(i + 1..i + 3), Some([0x80, 0xA8 | 0xA9]))) {
            i += 1;
        }
        i
    }

    fn name(&mut self, from: usize) -> R<(Key, bool)> {
        let mut i = from;
        while matches!(self.peek(i), b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$') {
            i += 1;
        }
        if self.peek(i) < 128 && self.peek(i) != b'\\' {
            if i == from {
                return self.fail("a name is missing");
            }
            self.to = i;
            return Ok((Key::from(&self.text[from..i]), false));
        }
        let mut s = String::new();
        i = from;
        let mut escaped = false;
        while let Some(c) = self.char_at(i) {
            if c == '\\' && self.peek(i + 1) == b'u' {
                let (c, n) = self.unicode(i + 2)?;
                s.push(c);
                i = n;
                escaped = true;
            } else if is_part(c) {
                s.push(c);
                i += c.len_utf8();
            } else {
                break;
            }
        }
        self.to = i;
        if s.is_empty() {
            return self.fail("a name is missing");
        }
        Ok((Key::from(&*s), escaped))
    }

    /// What follows `\u`: the character and where it ends.
    fn unicode(&self, i: usize) -> R<(char, usize)> {
        let bad = || self.fail("an escape is malformed");
        let hex = |a: usize, b: usize| self.text.get(a..b).filter(|s| s.bytes().all(|c| c.is_ascii_hexdigit())).and_then(|s| u32::from_str_radix(s, 16).ok());
        if self.peek(i) == b'{' {
            let Some(n) = self.s[i..].iter().position(|b| *b == b'}') else { return bad() };
            return match hex(i + 1, i + n).and_then(char::from_u32) {
                Some(c) => Ok((c, i + n + 1)),
                None => bad(),
            };
        }
        let Some(a) = hex(i, i + 4) else { return bad() };
        if (0xD800..0xDC00).contains(&a) && self.s[i + 4..].starts_with(b"\\u") {
            if let Some(b) = hex(i + 6, i + 10).filter(|b| (0xDC00..0xE000).contains(b)) {
                return Ok((char::from_u32(0x10000 + ((a - 0xD800) << 10) + (b - 0xDC00)).unwrap_or(' '), i + 10));
            }
        }
        Ok((Str::from_units(&[a as u16]).chars().next().unwrap_or(' '), i + 4))
    }

    fn number(&mut self, i: usize) -> R<()> {
        let mut e = i;
        let radix = match (self.peek(i), self.peek(i + 1)) {
            (b'0', b'x' | b'X') => 16,
            (b'0', b'o' | b'O') => 8,
            (b'0', b'b' | b'B') => 2,
            _ => 10,
        };
        let digits = |s: &str| s.replace('_', "");
        if radix != 10 {
            e += 2;
            while self.peek(e).is_ascii_hexdigit() || self.peek(e) == b'_' {
                e += 1;
            }
            let Some(v) = BigInt::from_digits(&digits(&self.text[i + 2..e]), radix) else { return self.fail("a number is malformed") };
            if self.peek(e) == b'n' {
                (self.tok, self.to) = (Tok::Big(Rc::new(v)), e + 1);
            } else {
                (self.tok, self.to) = (Tok::Num(v.to_f64()), e);
            }
        } else {
            let run = |mut e: usize| {
                while self.peek(e).is_ascii_digit() || self.peek(e) == b'_' {
                    e += 1;
                }
                e
            };
            e = run(e);
            if self.peek(e) == b'n' {
                let v = BigInt::from_digits(&digits(&self.text[i..e]), 10).unwrap_or_else(BigInt::zero);
                (self.tok, self.to) = (Tok::Big(Rc::new(v)), e + 1);
                return Ok(());
            }
            // Numbers of old scripts: 017 is 15.
            if self.peek(i) == b'0' && e > i + 1 && self.s[i..e].iter().all(|b| (b'0'..b'8').contains(b)) {
                let v = u64::from_str_radix(&self.text[i..e], 8).unwrap_or(0);
                (self.tok, self.to) = (Tok::Num(v as f64), e);
                return Ok(());
            }
            if self.peek(e) == b'.' {
                e = run(e + 1);
            }
            if matches!(self.peek(e), b'e' | b'E') {
                let s = e + 1 + matches!(self.peek(e + 1), b'+' | b'-') as usize;
                if self.peek(s).is_ascii_digit() {
                    e = run(s);
                }
            }
            let t = &self.text[i..e];
            let v = if t.contains('_') { digits(t).parse() } else { t.parse() };
            let Ok(v) = v else { return self.fail("a number is malformed") };
            (self.tok, self.to) = (Tok::Num(v), e);
        }
        if self.char_at(self.to).is_some_and(is_start) {
            return self.fail("a number is malformed");
        }
        Ok(())
    }

    /// An escape at `\`: adds what it means, and says where it ends.
    fn escape(&self, i: usize, out: &mut String) -> R<usize> {
        let Some(c) = self.char_at(i + 1) else { return self.fail("the text ends in an escape") };
        let mut n = i + 1 + c.len_utf8();
        match c {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'b' => out.push('\u{8}'),
            'v' => out.push('\u{B}'),
            'f' => out.push('\u{C}'),
            '\r' => n += (self.peek(n) == b'\n') as usize,
            '\n' | '\u{2028}' | '\u{2029}' => {}
            'x' => match self.text.get(n..n + 2).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(v) => {
                    out.push(v as char);
                    n += 2;
                }
                None => return self.fail("an escape is malformed"),
            },
            'u' => {
                let (c, e) = self.unicode(n)?;
                out.push(c);
                n = e;
            }
            '0'..='7' => {
                let mut v = c as u32 - 48;
                while matches!(self.peek(n), b'0'..=b'7') && v * 8 + self.peek(n) as u32 - 48 < 256 && n < i + 4 {
                    v = v * 8 + self.peek(n) as u32 - 48;
                    n += 1;
                }
                out.push(char::from_u32(v).unwrap_or(' '));
            }
            c => out.push(c),
        }
        Ok(n)
    }

    fn string(&mut self, i: usize) -> R<()> {
        let q = self.s[i];
        let mut out = String::new();
        let mut at = i + 1;
        loop {
            let from = at;
            while at < self.s.len() && self.s[at] != q && !matches!(self.s[at], b'\\' | b'\n') {
                at += 1;
            }
            out.push_str(&self.text[from..at]);
            match self.peek(at) {
                b'\\' => at = self.escape(at, &mut out)?,
                b if b == q && at < self.s.len() => break,
                _ => return self.fail("a text does not end"),
            }
        }
        (self.tok, self.to) = (Tok::Str(out.into()), at + 1);
        Ok(())
    }

    /// The parts of a template, after its first `` ` ``.
    #[allow(clippy::type_complexity)]
    fn template(&mut self) -> R<(Vec<Option<Str>>, Vec<Str>, Vec<Ex>)> {
        let (mut texts, mut raws, mut exs) = (Vec::new(), Vec::new(), Vec::new());
        let mut at = self.to;
        loop {
            let mut out = Some(String::new());
            let start = at;
            loop {
                let from = at;
                while at < self.s.len() && !matches!(self.s[at], b'`' | b'\\' | b'$' | b'\r') {
                    at += 1;
                }
                if let Some(o) = &mut out {
                    o.push_str(&self.text[from..at]);
                }
                match self.peek(at) {
                    b'\\' => {
                        let mut t = String::new();
                        match self.escape(at, &mut t) {
                            Ok(n) => {
                                at = n;
                                if let Some(o) = &mut out {
                                    o.push_str(&t);
                                }
                            }
                            // Only good for a tag, which gets it as written.
                            Err(_) => {
                                out = None;
                                at = (at + 2).min(self.s.len());
                            }
                        }
                    }
                    b'\r' => {
                        at += 1 + (self.peek(at + 1) == b'\n') as usize;
                        if let Some(o) = &mut out {
                            o.push('\n');
                        }
                    }
                    b'$' if self.peek(at + 1) == b'{' => break,
                    b'$' => {
                        at += 1;
                        if let Some(o) = &mut out {
                            o.push('$');
                        }
                    }
                    b'`' => break,
                    _ => return self.fail("a template does not end"),
                }
            }
            texts.push(out.map(Str::from));
            raws.push(self.text[start..at].replace("\r\n", "\n").replace('\r', "\n").into());
            if self.s[at] == b'`' {
                self.to = at + 1;
                self.next()?;
                return Ok((texts, raws, exs));
            }
            self.to = at + 2;
            self.next()?;
            let no_in = std::mem::take(&mut self.no_in);
            exs.push(self.expression()?);
            self.no_in = no_in;
            if self.tok != Tok::P(p("}")) {
                return self.odd();
            }
            at = self.to;
        }
    }

    fn is(&self, s: &str) -> bool {
        self.tok == Tok::P(p(s))
    }

    fn eat(&mut self, s: &str) -> R<bool> {
        let y = self.is(s);
        if y {
            self.next()?;
        }
        Ok(y)
    }

    fn need(&mut self, s: &str) -> R<()> {
        if self.eat(s)? { Ok(()) } else { self.odd() }
    }

    fn word(&self, k: Key) -> bool {
        self.tok == Tok::Id(k, false)
    }

    fn eat_word(&mut self, k: Key) -> R<bool> {
        let y = self.word(k);
        if y {
            self.next()?;
        }
        Ok(y)
    }

    fn need_word(&mut self, k: Key) -> R<()> {
        if self.eat_word(k)? { Ok(()) } else { self.odd() }
    }

    /// The end of a statement, which may be left out.
    fn semi(&mut self) -> R<()> {
        if self.eat(";")? || self.is("}") || self.tok == Tok::End || self.fresh { Ok(()) } else { self.odd() }
    }

    /// Looks at the token after the next one.
    fn after(&mut self) -> R<(Tok, bool)> {
        let keep = (self.tok.clone(), self.from, self.to, self.last, self.fresh);
        self.next()?;
        let r = (self.tok.clone(), self.fresh);
        (self.tok, self.from, self.to, self.last, self.fresh) = keep;
        Ok(r)
    }

    /// A name for something that is declared.
    fn binding(&mut self) -> R<Key> {
        match self.tok {
            Tok::Id(k, _) if !reserved(k) && !(k == key::K_YIELD && (self.generator || self.strict)) && !(k == key::K_AWAIT && (self.is_async || self.module)) => {
                self.next()?;
                Ok(k)
            }
            _ => self.odd(),
        }
    }

    // -- Statements

    fn declare(&mut self, k: Key, d: Decl) {
        let n = self.scopes.len();
        // In old scripts a function of a block is known around it too.
        if d == Decl::Func && !self.strict && self.scopes[n - 1].vars.is_none() {
            let at = self.scopes.iter().rposition(|s| s.vars.is_some()).unwrap_or(0);
            if !self.scopes[at..n - 1].iter().any(|s| s.decls.iter().any(|x| x.0 == k)) {
                self.declare(k, Decl::Var);
            }
        }
        let at = if d == Decl::Var { self.scopes.iter().rposition(|s| s.vars.is_some()).unwrap_or(0) } else { n - 1 };
        let s = &mut self.scopes[at];
        match (&mut s.vars, d) {
            (Some(v), Decl::Var) => {
                if !v.contains(&k) {
                    v.push(k);
                }
            }
            _ => {
                s.decls.retain(|x| x.0 != k);
                s.decls.push((k, d));
            }
        }
    }

    /// Whether `"use strict"` stands at the beginning.
    fn directives(&mut self) -> bool {
        // Looked at in the source: texts are read as statements later.
        let mut rest = self.text[self.from..].trim_start();
        while let Some(q) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            let Some(e) = rest[1..].find(q) else { return false };
            if &rest[1..e + 1] == "use strict" {
                return true;
            }
            rest = rest[e + 2..].trim_start().trim_start_matches(';').trim_start();
        }
        false
    }

    fn block(&mut self) -> R<Block> {
        self.need("{")?;
        self.scopes.push(Scope { decls: Vec::new(), vars: None });
        let mut body = Vec::new();
        while !self.is("}") {
            body.push(self.statement(true)?);
        }
        let decls = self.scopes.pop().map(|s| s.decls).unwrap_or_default();
        self.next()?;
        Ok(Block { decls, body })
    }

    fn enter(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > 1000 { self.fail("it is nested too deep") } else { Ok(()) }
    }

    fn statement(&mut self, decl: bool) -> R<St> {
        self.enter()?;
        let at = self.from as u32;
        let kind = self.statement_kind(decl)?;
        self.depth -= 1;
        Ok(St { at, kind })
    }

    fn sub(&mut self) -> R<Box<St>> {
        Ok(Box::new(self.statement(false)?))
    }

    fn head(&mut self) -> R<Ex> {
        self.need("(")?;
        let e = self.expression()?;
        self.need(")")?;
        Ok(e)
    }

    fn statement_kind(&mut self, decl: bool) -> R<Kind> {
        match self.tok {
            Tok::P(c) if c == p("{") => return Ok(Kind::Block(self.block()?)),
            Tok::P(c) if c == p(";") => {
                self.next()?;
                return Ok(Kind::Empty);
            }
            Tok::Id(k, false) => match k {
                key::K_VAR | key::K_CONST => {
                    self.next()?;
                    let d = if k == key::K_VAR { Decl::Var } else { Decl::Const };
                    let v = self.vars(d)?;
                    self.semi()?;
                    return Ok(Kind::Var(d, v));
                }
                key::K_LET if matches!(self.after()?.0, Tok::Id(k, _) if !matches!(k, key::K_IN | key::K_INSTANCEOF)) || matches!(self.after()?.0, Tok::P(c) if c == p("[") || c == p("{")) => {
                    self.next()?;
                    let v = self.vars(Decl::Let)?;
                    self.semi()?;
                    return Ok(Kind::Var(Decl::Let, v));
                }
                key::K_FUNCTION => {
                    let f = self.function(false)?;
                    if let Some(n) = f.name {
                        self.declare(n, Decl::Func);
                    }
                    return Ok(Kind::Func(f));
                }
                key::K_ASYNC if matches!(self.after()?, (Tok::Id(key::K_FUNCTION, false), false)) => {
                    let f = self.function(false)?;
                    if let Some(n) = f.name {
                        self.declare(n, Decl::Func);
                    }
                    return Ok(Kind::Func(f));
                }
                key::K_CLASS if decl => {
                    let c = self.class()?;
                    if let Some(n) = c.name {
                        self.declare(n, Decl::Class);
                    }
                    return Ok(Kind::Class(c));
                }
                key::K_IF => {
                    self.next()?;
                    let c = self.head()?;
                    let a = self.sub()?;
                    let b = if self.eat_word(key::K_ELSE)? { Some(self.sub()?) } else { None };
                    return Ok(Kind::If(c, a, b));
                }
                key::K_FOR => return self.for_loop(),
                key::K_WHILE => {
                    self.next()?;
                    let c = self.head()?;
                    return Ok(Kind::While(c, self.sub()?));
                }
                key::K_DO => {
                    self.next()?;
                    let b = self.sub()?;
                    self.need_word(key::K_WHILE)?;
                    let c = self.head()?;
                    self.eat(";")?;
                    return Ok(Kind::Do(b, c));
                }
                key::RETURN => {
                    if !self.scopes.iter().skip(1).any(|s| s.vars.is_some()) {
                        return self.odd();
                    }
                    self.next()?;
                    let e = if self.is(";") || self.is("}") || self.tok == Tok::End || self.fresh { None } else { Some(self.expression()?) };
                    self.semi()?;
                    return Ok(Kind::Return(e));
                }
                key::K_BREAK | key::K_CONTINUE => {
                    self.next()?;
                    let l = match self.tok {
                        Tok::Id(l, _) if !self.fresh && !reserved(l) => {
                            self.next()?;
                            Some(l)
                        }
                        _ => None,
                    };
                    self.semi()?;
                    return Ok(if k == key::K_BREAK { Kind::Break(l) } else { Kind::Continue(l) });
                }
                key::THROW => {
                    self.next()?;
                    let e = self.expression()?;
                    self.semi()?;
                    return Ok(Kind::Throw(e));
                }
                key::K_TRY => {
                    self.next()?;
                    let b = self.block()?;
                    let mut c = None;
                    if self.eat_word(key::K_CATCH)? {
                        let pat = if self.eat("(")? {
                            let q = self.pattern()?;
                            self.need(")")?;
                            Some(q)
                        } else {
                            None
                        };
                        c = Some((pat, self.block()?));
                    }
                    let f = if self.eat_word(key::K_FINALLY)? { Some(Rc::new(self.block()?)) } else { None };
                    if c.is_none() && f.is_none() {
                        return self.odd();
                    }
                    return Ok(Kind::Try(b, c, f));
                }
                key::K_SWITCH => return self.switch(),
                key::K_WITH => {
                    self.next()?;
                    let o = self.head()?;
                    return Ok(Kind::With(o, self.sub()?));
                }
                key::K_DEBUGGER => {
                    self.next()?;
                    self.semi()?;
                    return Ok(Kind::Empty);
                }
                key::K_IMPORT if self.module && !matches!(self.after()?.0, Tok::P(c) if c == p("(") || c == p(".")) => return self.import(),
                key::K_EXPORT if self.module => return self.export(),
                k if !reserved(k) && self.after()?.0 == Tok::P(p(":")) => {
                    self.next()?;
                    self.next()?;
                    return Ok(Kind::Label(k, self.sub()?));
                }
                _ => {}
            },
            _ => {}
        }
        let e = self.expression()?;
        self.semi()?;
        Ok(Kind::Ex(e))
    }

    fn vars(&mut self, d: Decl) -> R<Vec<(Pat, Option<Ex>)>> {
        let mut v = Vec::new();
        loop {
            let q = self.pattern()?;
            let mut names = Vec::new();
            q.names(&mut names);
            names.into_iter().for_each(|n| self.declare(n, d));
            let e = if self.eat("=")? { Some(self.assign()?) } else { None };
            v.push((q, e));
            if !self.eat(",")? {
                return Ok(v);
            }
        }
    }

    fn for_loop(&mut self) -> R<Kind> {
        self.next()?;
        let wait = self.eat_word(key::K_AWAIT)?;
        self.need("(")?;
        self.scopes.push(Scope { decls: Vec::new(), vars: None });
        let at = self.from as u32;
        let mut first = None;
        let after = if self.tok == Tok::Id(key::K_LET, false) { self.after()?.0 } else { Tok::End };
        let d = match self.tok {
            Tok::Id(key::K_VAR, false) => Some(Decl::Var),
            Tok::Id(key::K_CONST, false) => Some(Decl::Const),
            Tok::Id(key::K_LET, false) if !matches!(after, Tok::Id(key::K_IN | key::K_OF, _) | Tok::P(_)) || matches!(after, Tok::P(c) if c == p("[") || c == p("{")) => Some(Decl::Let),
            _ => None,
        };
        let mut head = None;
        if let Some(d) = d {
            self.next()?;
            let q = self.pattern()?;
            let mut names = Vec::new();
            q.names(&mut names);
            names.into_iter().for_each(|n| self.declare(n, d));
            if self.word(key::K_IN) || self.word(key::K_OF) {
                head = Some(Head::Decl(d, q));
            } else {
                self.no_in = true;
                let e = if self.eat("=")? { Some(self.assign()?) } else { None };
                if d == Decl::Var && self.word(key::K_IN) {
                    // `for (var i = 0 in x)` of old scripts.
                    head = Some(Head::Decl(d, q));
                } else {
                    let mut v = vec![(q, e)];
                    if self.eat(",")? {
                        v.extend(self.vars(d)?);
                    }
                    first = Some(Box::new(St { at, kind: Kind::Var(d, v) }));
                }
                self.no_in = false;
            }
        } else if !self.is(";") {
            self.no_in = true;
            let e = self.expression()?;
            self.no_in = false;
            if self.word(key::K_IN) || self.word(key::K_OF) {
                head = Some(Head::To(self.as_pattern(e)?));
            } else {
                first = Some(Box::new(St { at, kind: Kind::Ex(e) }));
            }
        }
        let kind = if let Some(h) = head {
            let of = self.word(key::K_OF);
            self.next()?;
            let e = if of { self.assign()? } else { self.expression()? };
            self.need(")")?;
            let b = self.sub()?;
            if of { Kind::ForOf(h, e, b, wait) } else { Kind::ForIn(h, e, b) }
        } else {
            self.need(";")?;
            let c = if self.is(";") { None } else { Some(self.expression()?) };
            self.need(";")?;
            let u = if self.is(")") { None } else { Some(self.expression()?) };
            self.need(")")?;
            Kind::For(first, c, u, self.sub()?)
        };
        // The names of the head are declared where the loop makes them.
        self.scopes.pop();
        Ok(kind)
    }

    fn switch(&mut self) -> R<Kind> {
        self.next()?;
        let e = self.head()?;
        self.need("{")?;
        self.scopes.push(Scope { decls: Vec::new(), vars: None });
        let mut cases = Vec::new();
        while !self.eat("}")? {
            let c = if self.eat_word(key::DEFAULT)? {
                None
            } else {
                self.need_word(key::K_CASE)?;
                Some(self.expression()?)
            };
            self.need(":")?;
            let mut body = Vec::new();
            while !self.word(key::K_CASE) && !self.word(key::DEFAULT) && !self.is("}") {
                body.push(self.statement(true)?);
            }
            cases.push((c, body));
        }
        let decls = self.scopes.pop().map(|s| s.decls).unwrap_or_default();
        Ok(Kind::Switch(e, decls, cases))
    }

    /// A name in a list of a module, which may be a text.
    fn outer(&mut self) -> R<Key> {
        let k = match &self.tok {
            Tok::Id(k, _) => *k,
            Tok::Str(s) => Key::of(s),
            _ => return self.odd(),
        };
        self.next()?;
        Ok(k)
    }

    fn place(&mut self) -> R<Str> {
        let Tok::Str(s) = self.tok.clone() else { return self.odd() };
        self.next()?;
        // `with { type: "json" }`
        if self.word(key::K_WITH) && !self.fresh {
            self.next()?;
            self.object()?;
        }
        self.semi()?;
        Ok(s)
    }

    fn import(&mut self) -> R<Kind> {
        self.next()?;
        if let Tok::Str(_) = self.tok {
            return Ok(Kind::Import(self.place()?, Vec::new()));
        }
        let mut l = Vec::new();
        if let Tok::Id(k, _) = self.tok {
            self.next()?;
            l.push((Some(key::DEFAULT), k));
            self.eat(",")?;
        }
        if self.eat("*")? {
            self.need_word(key::K_AS)?;
            l.push((None, self.binding()?));
        } else if self.eat("{")? {
            while !self.eat("}")? {
                let a = self.outer()?;
                let b = if self.eat_word(key::K_AS)? { self.binding()? } else { a };
                l.push((Some(a), b));
                if !self.is("}") {
                    self.need(",")?;
                }
            }
        }
        l.iter().for_each(|x| self.declare(x.1, Decl::Const));
        self.need_word(key::K_FROM)?;
        Ok(Kind::Import(self.place()?, l))
    }

    fn export(&mut self) -> R<Kind> {
        self.next()?;
        if self.eat_word(key::DEFAULT)? {
            let named = match self.tok {
                Tok::Id(key::K_FUNCTION | key::K_CLASS, false) => true,
                Tok::Id(key::K_ASYNC, false) => matches!(self.after()?, (Tok::Id(key::K_FUNCTION, false), false)),
                _ => false,
            };
            let mut e = self.assign()?;
            if let (true, Ex::Func(f)) = (named, &mut e) {
                if let Some(f) = Rc::get_mut(f) {
                    f.own_name = false;
                }
            }
            if !named {
                self.semi()?;
            }
            // `export default function f() {}` declares f as well.
            let name = match &e {
                Ex::Func(f) if named => f.name,
                Ex::Class(c) if named => c.name,
                _ => None,
            };
            if let Some(n) = name {
                self.declare(n, Decl::Let);
                return Ok(Kind::ExportDefault(Ex::Assign(How::Set, Box::new(Pat::Id(n)), Box::new(e))));
            }
            return Ok(Kind::ExportDefault(e));
        }
        if self.eat("*")? {
            let to = if self.eat_word(key::K_AS)? { Some(self.outer()?) } else { None };
            self.need_word(key::K_FROM)?;
            return Ok(Kind::ExportFrom(self.place()?, vec![(None, to)]));
        }
        if self.eat("{")? {
            let mut l = Vec::new();
            while !self.eat("}")? {
                let a = self.outer()?;
                let b = if self.eat_word(key::K_AS)? { self.outer()? } else { a };
                l.push((a, b));
                if !self.is("}") {
                    self.need(",")?;
                }
            }
            if self.eat_word(key::K_FROM)? {
                return Ok(Kind::ExportFrom(self.place()?, l.into_iter().map(|(a, b)| (Some(a), Some(b))).collect()));
            }
            self.semi()?;
            return Ok(Kind::Export(l));
        }
        let at = self.from as u32;
        let k = self.statement_kind(true)?;
        let mut names = Vec::new();
        match &k {
            Kind::Var(_, l) => l.iter().for_each(|x| x.0.names(&mut names)),
            Kind::Func(f) => names.extend(f.name),
            Kind::Class(c) => names.extend(c.name),
            _ => return self.odd(),
        }
        let list = St { at, kind: Kind::Export(names.into_iter().map(|n| (n, n)).collect()) };
        Ok(Kind::Block(Block { decls: vec![(key::EMPTY, Decl::Var)], body: vec![St { at, kind: k }, list] }))
    }

    // -- Patterns

    fn pattern(&mut self) -> R<Pat> {
        self.enter()?;
        let q = if self.is("[") || self.is("{") {
            let no_in = std::mem::take(&mut self.no_in);
            let e = if self.is("[") { self.array()? } else { self.object()? };
            self.no_in = no_in;
            self.as_pattern(e)?
        } else {
            Pat::Id(self.binding()?)
        };
        self.depth -= 1;
        Ok(q)
    }

    /// An expression that turned out to be a pattern.
    fn as_pattern(&self, e: Ex) -> R<Pat> {
        let with = |e: Ex| -> R<(Pat, Option<Ex>)> {
            match e {
                Ex::Assign(How::Set, q, d) => Ok((*q, Some(*d))),
                e => Ok((self.as_pattern(e)?, None)),
            }
        };
        match e {
            Ex::Id(k) => Ok(Pat::Id(k)),
            Ex::Dot(_, _, false) | Ex::At(_, _, false) | Ex::Private(_, _, false) | Ex::SuperDot(_) | Ex::SuperAt(_) => Ok(Pat::To(e)),
            Ex::Paren(e) if !matches!(*e, Ex::Array(_) | Ex::Object(_)) => self.as_pattern(*e),
            Ex::Array(l) => {
                let mut out = Vec::new();
                let mut rest = None;
                for e in l {
                    match e {
                        Ex::Hole => out.push(None),
                        Ex::Spread(e) => rest = Some(Box::new(self.as_pattern(*e)?)),
                        e => out.push(Some(with(e)?)),
                    }
                }
                Ok(Pat::Array(out, rest))
            }
            Ex::Object(l) => {
                let mut out = Vec::new();
                let mut rest = None;
                for q in l {
                    match q {
                        Prop::Value(n, e) => {
                            let (q, d) = with(e)?;
                            out.push((n, q, d));
                        }
                        Prop::Cover(k, d) => out.push((Name::Key(k), Pat::Id(k), Some(d))),
                        Prop::Spread(e) => rest = Some(Box::new(self.as_pattern(e)?)),
                        _ => return self.fail("this takes no value"),
                    }
                }
                Ok(Pat::Object(out, rest))
            }
            _ => self.fail("this takes no value"),
        }
    }

    // -- Functions

    /// `function`, with or without `async` before it.
    fn function(&mut self, own: bool) -> R<Rc<Func>> {
        let from = self.from;
        let is_async = self.eat_word(key::K_ASYNC)?;
        self.need_word(key::K_FUNCTION)?;
        let generator = self.eat("*")?;
        let name = match self.tok {
            Tok::Id(k, _) if !reserved(k) => {
                self.next()?;
                Some(k)
            }
            _ => None,
        };
        let f = Func { name, is_async, generator, own_name: own && name.is_some(), from, ..Func::default() };
        self.rest_of_function(f)
    }

    /// The parameters and the body.
    fn rest_of_function(&mut self, mut f: Func) -> R<Rc<Func>> {
        let keep = (self.is_async, self.generator, self.strict, std::mem::take(&mut self.no_in));
        (self.is_async, self.generator) = (f.is_async, f.generator);
        self.scopes.push(Scope { decls: Vec::new(), vars: Some(Vec::new()) });
        self.need("(")?;
        while !self.eat(")")? {
            if self.eat("...")? {
                f.rest = Some(self.pattern()?);
                self.eat(",")?;
                self.need(")")?;
                break;
            }
            let q = self.pattern()?;
            let d = if self.eat("=")? { Some(self.assign()?) } else { None };
            f.params.push((q, d));
            if !self.is(")") {
                self.need(",")?;
            }
        }
        self.body(&mut f)?;
        (self.is_async, self.generator, self.strict, self.no_in) = keep;
        Ok(Rc::new(f))
    }

    /// The body with its braces; the token after it is read as what comes
    /// after the function.
    fn body(&mut self, f: &mut Func) -> R<()> {
        self.enter()?;
        if !self.is("{") {
            return self.odd();
        }
        let strict = self.strict;
        self.next()?;
        self.strict |= self.directives();
        f.strict = self.strict;
        while !self.is("}") {
            f.body.push(self.statement(true)?);
        }
        f.to = self.to;
        self.strict = strict;
        if let Some(s) = self.scopes.pop() {
            (f.vars, f.decls) = (s.vars.unwrap_or_default(), s.decls);
        }
        self.depth -= 1;
        self.next()
    }

    /// What comes after the parameters of an arrow function.
    fn arrow(&mut self, params: Vec<Ex>, is_async: bool, from: usize) -> R<Ex> {
        if self.fresh {
            return self.odd();
        }
        let mut f = Func { arrow: true, is_async, from, ..Func::default() };
        for e in params {
            match e {
                Ex::Spread(e) => f.rest = Some(self.as_pattern(*e)?),
                Ex::Assign(How::Set, q, d) => f.params.push((*q, Some(*d))),
                e => f.params.push((self.as_pattern(e)?, None)),
            }
        }
        let keep = (self.is_async, self.generator);
        (self.is_async, self.generator) = (is_async, false);
        self.next()?;
        if self.is("{") {
            self.scopes.push(Scope { decls: Vec::new(), vars: Some(Vec::new()) });
            let no_in = std::mem::take(&mut self.no_in);
            self.body(&mut f)?;
            self.no_in = no_in;
        } else {
            let at = self.from as u32;
            let e = self.assign()?;
            f.strict = self.strict;
            f.to = self.last;
            f.body.push(St { at, kind: Kind::Return(Some(e)) });
        }
        (self.is_async, self.generator) = keep;
        Ok(Ex::Func(Rc::new(f)))
    }

    /// The name of a property, and whether it can stand alone as a variable.
    fn prop_name(&mut self) -> R<(Name, Option<Key>)> {
        let (n, short) = match self.tok.clone() {
            Tok::Id(k, _) => (Name::Key(k), Some(k)),
            Tok::Str(s) => (Name::Key(Key::of(&s)), None),
            Tok::Num(v) => (Name::Key(Key::from(&*super::value::number_text(v))), None),
            Tok::Big(b) => (Name::Key(Key::from(&*b.to_string_radix(10))), None),
            Tok::Private(k) => (Name::Private(k), None),
            Tok::P(c) if c == p("[") => {
                self.next()?;
                let no_in = std::mem::take(&mut self.no_in);
                let e = self.assign()?;
                self.no_in = no_in;
                if !self.is("]") {
                    return self.odd();
                }
                (Name::Made(e), None)
            }
            _ => return self.odd(),
        };
        self.next()?;
        Ok((n, short))
    }

    /// Whether what comes next ends the name of a member, so that `get` and
    /// its like are names themselves.
    fn ends_name(&self) -> bool {
        ["(", ",", "}", ":", "=", ";"].iter().any(|s| self.is(s)) || self.tok == Tok::End
    }

    fn object(&mut self) -> R<Ex> {
        self.enter()?;
        self.need("{")?;
        let no_in = std::mem::take(&mut self.no_in);
        let mut l = Vec::new();
        while !self.eat("}")? {
            let from = self.from;
            if self.eat("...")? {
                l.push(Prop::Spread(self.assign()?));
            } else {
                let mut f = Func { method: true, from, ..Func::default() };
                let mut what = None;
                if let Tok::Id(k @ (key::GET | key::SET | key::K_ASYNC), false) = self.tok {
                    self.next()?;
                    if self.ends_name() {
                        // It was the name.
                        self.member_of_object(Name::Key(k), Some(k), f, &mut l)?;
                        if !self.is("}") {
                            self.need(",")?;
                        }
                        continue;
                    }
                    if k == key::K_ASYNC {
                        f.is_async = true;
                    } else {
                        what = Some(k);
                    }
                }
                if self.eat("*")? {
                    f.generator = true;
                }
                let (n, short) = self.prop_name()?;
                match what {
                    Some(k) => {
                        f.name = if let Name::Key(k) = &n { Some(*k) } else { None };
                        let f = self.rest_of_function(f)?;
                        l.push(if k == key::GET { Prop::Get(n, f) } else { Prop::Set(n, f) });
                    }
                    None => self.member_of_object(n, short, f, &mut l)?,
                }
            }
            if !self.is("}") {
                self.need(",")?;
            }
        }
        self.no_in = no_in;
        self.depth -= 1;
        Ok(Ex::Object(l))
    }

    fn member_of_object(&mut self, n: Name, short: Option<Key>, mut f: Func, l: &mut Vec<Prop>) -> R<()> {
        if self.is("(") {
            f.name = if let Name::Key(k) = &n { Some(*k) } else { None };
            l.push(Prop::Value(n, Ex::Func(self.rest_of_function(f)?)));
        } else if self.eat(":")? {
            l.push(Prop::Value(n, self.assign()?));
        } else if let Some(k) = short.filter(|k| !reserved(*k)) {
            if self.eat("=")? {
                l.push(Prop::Cover(k, self.assign()?));
            } else {
                l.push(Prop::Value(n, Ex::Id(k)));
            }
        } else {
            return self.odd();
        }
        Ok(())
    }

    fn array(&mut self) -> R<Ex> {
        self.enter()?;
        self.need("[")?;
        let no_in = std::mem::take(&mut self.no_in);
        let mut l = Vec::new();
        while !self.eat("]")? {
            if self.eat(",")? {
                l.push(Ex::Hole);
                continue;
            }
            l.push(if self.eat("...")? { Ex::Spread(Box::new(self.assign()?)) } else { self.assign()? });
            if !self.is("]") {
                self.need(",")?;
            }
        }
        self.no_in = no_in;
        self.depth -= 1;
        Ok(Ex::Array(l))
    }

    fn class(&mut self) -> R<Class> {
        let from = self.from;
        self.need_word(key::K_CLASS)?;
        let strict = std::mem::replace(&mut self.strict, true);
        let name = match self.tok {
            Tok::Id(k, _) if !reserved(k) => {
                self.next()?;
                Some(k)
            }
            _ => None,
        };
        let parent = if self.eat_word(key::K_EXTENDS)? { Some(self.postfix()?) } else { None };
        let mut c = Class { name, parent, ctor: None, members: Vec::new(), from, to: 0 };
        self.need("{")?;
        while !self.is("}") {
            if self.eat(";")? {
                continue;
            }
            self.member(&mut c)?;
        }
        c.to = self.to;
        self.strict = strict;
        self.next()?;
        Ok(c)
    }

    fn member(&mut self, c: &mut Class) -> R<()> {
        let from = self.from;
        let mut f = Func { method: true, strict: true, from, ..Func::default() };
        let mut fixed = false;
        let mut kind = None;
        let mut name = None;
        for word in [&[key::K_STATIC][..], &[key::GET, key::SET, key::K_ASYNC]] {
            let Tok::Id(k, false) = self.tok else { continue };
            if name.is_some() || !word.contains(&k) {
                continue;
            }
            self.next()?;
            if self.ends_name() || self.fresh && k != key::K_STATIC && !self.is("*") {
                name = Some(Name::Key(k));
            } else if k == key::K_STATIC {
                fixed = true;
                if self.is("{") {
                    self.scopes.push(Scope { decls: Vec::new(), vars: Some(Vec::new()) });
                    let keep = (std::mem::take(&mut self.is_async), std::mem::take(&mut self.generator));
                    self.body(&mut f)?;
                    (self.is_async, self.generator) = keep;
                    c.members.push(Member { fixed, name: Name::Key(key::EMPTY), what: What::Block(Rc::new(f)) });
                    return Ok(());
                }
            } else if k == key::K_ASYNC {
                f.is_async = true;
            } else {
                kind = Some(k);
            }
        }
        if name.is_none() && self.eat("*")? {
            f.generator = true;
        }
        let name = match name {
            Some(n) => n,
            None => self.prop_name()?.0,
        };
        if self.is("(") {
            f.name = match &name {
                Name::Key(k) | Name::Private(k) => Some(*k),
                _ => None,
            };
            if !fixed && kind.is_none() && matches!(name, Name::Key(key::CONSTRUCTOR)) {
                f.class = Some(if c.parent.is_some() { Ctor::Derived } else { Ctor::Base });
                f.name = c.name;
                c.ctor = Some(self.rest_of_function(f)?);
                return Ok(());
            }
            let f = self.rest_of_function(f)?;
            let what = match kind {
                Some(key::GET) => What::Get(f),
                Some(_) => What::Set(f),
                None => What::Method(f),
            };
            c.members.push(Member { fixed, name, what });
            return Ok(());
        }
        let mut value = None;
        if self.eat("=")? {
            let keep = (std::mem::take(&mut self.is_async), std::mem::take(&mut self.generator));
            let at = self.from as u32;
            let e = self.assign()?;
            (self.is_async, self.generator) = keep;
            f.name = match &name {
                Name::Key(k) | Name::Private(k) => Some(*k),
                _ => None,
            };
            f.body.push(St { at, kind: Kind::Return(Some(e)) });
            value = Some(Rc::new(f));
        }
        self.semi()?;
        c.members.push(Member { fixed, name, what: What::Field(value) });
        Ok(())
    }

    // -- Expressions

    fn expression(&mut self) -> R<Ex> {
        let e = self.assign()?;
        if !self.is(",") {
            return Ok(e);
        }
        let mut l = vec![e];
        while self.eat(",")? {
            l.push(self.assign()?);
        }
        Ok(Ex::Seq(l))
    }

    fn assign(&mut self) -> R<Ex> {
        self.enter()?;
        let e = self.assign_kind()?;
        self.depth -= 1;
        Ok(e)
    }

    fn assign_kind(&mut self) -> R<Ex> {
        let from = self.from;
        match self.tok {
            Tok::Id(key::K_YIELD, false) if self.generator => {
                self.next()?;
                if self.fresh || [")", "]", "}", ",", ";", ":"].iter().any(|s| self.is(s)) || self.tok == Tok::End || self.word(key::K_IN) {
                    return Ok(Ex::Yield(None, false));
                }
                let all = self.eat("*")?;
                return Ok(Ex::Yield(Some(Box::new(self.assign()?)), all));
            }
            Tok::Id(key::K_ASYNC, false) => {
                // `async x => …`
                let (t, fresh) = self.after()?;
                if let Tok::Id(k, _) = t {
                    if !fresh && !reserved(k) {
                        self.next()?;
                        self.next()?;
                        if self.is("=>") {
                            return self.arrow(vec![Ex::Id(k)], true, from);
                        }
                        return self.odd();
                    }
                }
            }
            _ => {}
        }
        let e = self.conditional()?;
        if self.is("=>") {
            let params = match e {
                Ex::Id(k) => vec![Ex::Id(k)],
                // `async (x) => …` was read as a call.
                Ex::Call(f, l, false) if matches!(*f, Ex::Id(key::K_ASYNC)) => return self.arrow(l, true, from),
                Ex::Paren(e) => match *e {
                    Ex::Seq(l) => l,
                    e => vec![e],
                },
                _ => return self.odd(),
            };
            return self.arrow(params, false, from);
        }
        let Tok::P(c) = self.tok else { return Ok(e) };
        const HOWS: [(u32, How); 16] = [
            (p("="), How::Set),
            (p("+="), How::Bin(Bin::Add)),
            (p("-="), How::Bin(Bin::Sub)),
            (p("*="), How::Bin(Bin::Mul)),
            (p("/="), How::Bin(Bin::Div)),
            (p("%="), How::Bin(Bin::Mod)),
            (p("**="), How::Bin(Bin::Exp)),
            (p("&="), How::Bin(Bin::And)),
            (p("|="), How::Bin(Bin::Or)),
            (p("^="), How::Bin(Bin::Xor)),
            (p("<<="), How::Bin(Bin::Shl)),
            (p(">>="), How::Bin(Bin::Shr)),
            (p(">>>="), How::Bin(Bin::Ushr)),
            (p("&&="), How::Log(Log::And)),
            (p("||="), How::Log(Log::Or)),
            (p("??="), How::Log(Log::Nullish)),
        ];
        let Some((_, how)) = HOWS.iter().find(|h| h.0 == c) else { return Ok(e) };
        let to = self.as_pattern(e)?;
        if *how != How::Set && !matches!(to, Pat::Id(_) | Pat::To(_)) {
            return self.odd();
        }
        self.next()?;
        let v = self.assign()?;
        Ok(Ex::Assign(*how, Box::new(to), Box::new(v)))
    }

    fn conditional(&mut self) -> R<Ex> {
        let c = self.binary(0)?;
        if !self.is("?") {
            return Ok(c);
        }
        self.next()?;
        let no_in = std::mem::take(&mut self.no_in);
        let a = self.assign()?;
        self.no_in = no_in;
        self.need(":")?;
        let b = self.assign()?;
        Ok(Ex::Cond(Box::new(c), Box::new(a), Box::new(b)))
    }

    /// How tight the next sign binds, and what it does.
    fn sign(&self) -> Option<(u8, Result<Bin, Log>)> {
        Some(match self.tok {
            Tok::Id(key::K_IN, false) if !self.no_in => (7, Ok(Bin::In)),
            Tok::Id(key::K_INSTANCEOF, false) => (7, Ok(Bin::InstanceOf)),
            Tok::P(c) => {
                const SIGNS: [(u32, u8, Result<Bin, Log>); 23] = [
                    (p("??"), 1, Err(Log::Nullish)),
                    (p("||"), 1, Err(Log::Or)),
                    (p("&&"), 2, Err(Log::And)),
                    (p("|"), 3, Ok(Bin::Or)),
                    (p("^"), 4, Ok(Bin::Xor)),
                    (p("&"), 5, Ok(Bin::And)),
                    (p("=="), 6, Ok(Bin::Eq)),
                    (p("!="), 6, Ok(Bin::Ne)),
                    (p("==="), 6, Ok(Bin::Seq)),
                    (p("!=="), 6, Ok(Bin::Sne)),
                    (p("<"), 7, Ok(Bin::Lt)),
                    (p(">"), 7, Ok(Bin::Gt)),
                    (p("<="), 7, Ok(Bin::Le)),
                    (p(">="), 7, Ok(Bin::Ge)),
                    (p("<<"), 8, Ok(Bin::Shl)),
                    (p(">>"), 8, Ok(Bin::Shr)),
                    (p(">>>"), 8, Ok(Bin::Ushr)),
                    (p("+"), 9, Ok(Bin::Add)),
                    (p("-"), 9, Ok(Bin::Sub)),
                    (p("*"), 10, Ok(Bin::Mul)),
                    (p("/"), 10, Ok(Bin::Div)),
                    (p("%"), 10, Ok(Bin::Mod)),
                    (p("**"), 11, Ok(Bin::Exp)),
                ];
                let s = SIGNS.iter().find(|s| s.0 == c)?;
                (s.1, s.2)
            }
            _ => return None,
        })
    }

    fn binary(&mut self, least: u8) -> R<Ex> {
        let mut a = if let Tok::Private(k) = self.tok {
            // `#x in o`
            self.next()?;
            self.need_word(key::K_IN)?;
            Ex::HasPrivate(k, Box::new(self.binary(8)?))
        } else {
            self.unary()?
        };
        while let Some((n, what)) = self.sign() {
            if n <= least {
                break;
            }
            self.next()?;
            self.enter()?;
            // `**` goes from the right.
            let b = self.binary(if n == 11 { 10 } else { n })?;
            self.depth -= 1;
            a = match what {
                Ok(o) => Ex::Bin(o, Box::new(a), Box::new(b)),
                Err(o) => Ex::Log(o, Box::new(a), Box::new(b)),
            };
        }
        Ok(a)
    }

    fn unary(&mut self) -> R<Ex> {
        self.enter()?;
        let e = self.unary_kind()?;
        self.depth -= 1;
        Ok(e)
    }

    fn unary_kind(&mut self) -> R<Ex> {
        let o = match self.tok {
            Tok::P(c) if c == p("-") => Un::Neg,
            Tok::P(c) if c == p("+") => Un::Plus,
            Tok::P(c) if c == p("!") => Un::Not,
            Tok::P(c) if c == p("~") => Un::BitNot,
            Tok::P(c) if c == p("++") || c == p("--") => {
                self.next()?;
                let e = self.unary()?;
                self.as_target(&e)?;
                return Ok(Ex::Step(c == p("++"), true, Box::new(e)));
            }
            Tok::Id(key::K_TYPEOF, false) => Un::Typeof,
            Tok::Id(key::K_VOID, false) => Un::Void,
            Tok::Id(key::K_DELETE, false) => Un::Delete,
            Tok::Id(key::K_AWAIT, false) if self.is_async => {
                self.next()?;
                return Ok(Ex::Await(Box::new(self.unary()?)));
            }
            _ => {
                let e = self.postfix()?;
                if (self.is("++") || self.is("--")) && !self.fresh {
                    let up = self.is("++");
                    self.as_target(&e)?;
                    self.next()?;
                    return Ok(Ex::Step(up, false, Box::new(e)));
                }
                return Ok(e);
            }
        };
        self.next()?;
        let e = self.unary()?;
        Ok(match (o, e) {
            (Un::Neg, Ex::Num(n)) => Ex::Num(-n),
            (o, e) => Ex::Un(o, Box::new(e)),
        })
    }

    fn as_target(&self, e: &Ex) -> R<()> {
        match e {
            Ex::Id(_) | Ex::Dot(_, _, false) | Ex::At(_, _, false) | Ex::Private(_, _, false) | Ex::SuperDot(_) | Ex::SuperAt(_) => Ok(()),
            Ex::Paren(e) => self.as_target(e),
            _ => self.fail("this takes no value"),
        }
    }

    fn arguments(&mut self) -> R<Vec<Ex>> {
        self.need("(")?;
        let no_in = std::mem::take(&mut self.no_in);
        let mut l = Vec::new();
        while !self.eat(")")? {
            l.push(if self.eat("...")? { Ex::Spread(Box::new(self.assign()?)) } else { self.assign()? });
            if !self.is(")") {
                self.need(",")?;
            }
        }
        self.no_in = no_in;
        Ok(l)
    }

    /// Calls and members.
    fn postfix(&mut self) -> R<Ex> {
        let from = self.from;
        let e = self.primary()?;
        // An arrow function ends an expression.
        if matches!(&e, Ex::Func(f) if f.arrow) {
            return Ok(e);
        }
        self.tail(e, true, from)
    }

    fn tail(&mut self, mut e: Ex, calls: bool, from: usize) -> R<Ex> {
        let mut chain = false;
        loop {
            let Tok::P(c) = self.tok else {
                if self.tok == Tok::Template {
                    let (texts, raws, l) = self.template()?;
                    e = Ex::Tagged(Box::new(e), texts, raws, l);
                    continue;
                }
                break;
            };
            if c == p(".") {
                self.next()?;
                e = match self.tok {
                    Tok::Id(k, _) => Ex::Dot(Box::new(e), k, false),
                    Tok::Private(k) => Ex::Private(Box::new(e), k, false),
                    _ => return self.odd(),
                };
                self.next()?;
            } else if c == p("?.") && calls {
                chain = true;
                self.next()?;
                if self.is("(") {
                    e = Ex::Call(Box::new(e), self.arguments()?, true);
                } else if self.eat("[")? {
                    let no_in = std::mem::take(&mut self.no_in);
                    let k = self.expression()?;
                    self.no_in = no_in;
                    self.need("]")?;
                    e = Ex::At(Box::new(e), Box::new(k), true);
                } else {
                    e = match self.tok {
                        Tok::Id(k, _) => Ex::Dot(Box::new(e), k, true),
                        Tok::Private(k) => Ex::Private(Box::new(e), k, true),
                        _ => return self.odd(),
                    };
                    self.next()?;
                }
            } else if c == p("[") {
                self.next()?;
                let no_in = std::mem::take(&mut self.no_in);
                let k = self.expression()?;
                self.no_in = no_in;
                self.need("]")?;
                e = match k {
                    Ex::Str(s) => Ex::Dot(Box::new(e), Key::of(&s), false),
                    k => Ex::At(Box::new(e), Box::new(k), false),
                };
            } else if c == p("(") && calls {
                if matches!(e, Ex::Id(key::K_ASYNC)) && self.s[from..].starts_with(b"async") {
                    // It may be an arrow function, whose parameters may
                    // have values.
                    let l = self.arguments()?;
                    e = Ex::Call(Box::new(e), l, false);
                    if self.is("=>") {
                        return Ok(e);
                    }
                } else {
                    e = Ex::Call(Box::new(e), self.arguments()?, false);
                }
            } else {
                break;
            }
        }
        Ok(if chain { Ex::Chain(Box::new(e)) } else { e })
    }

    fn primary(&mut self) -> R<Ex> {
        let from = self.from;
        let e = match self.tok.clone() {
            Tok::Num(n) => Ex::Num(n),
            Tok::Str(s) => Ex::Str(s),
            Tok::Big(b) => Ex::Big(b),
            Tok::Template => {
                let (texts, _, l) = self.template()?;
                let Some(texts) = texts.into_iter().collect() else { return self.fail("an escape is malformed") };
                return Ok(Ex::Template(texts, l));
            }
            Tok::Id(k, escaped) => match k {
                _ if escaped => Ex::Id(k),
                key::K_FUNCTION => return Ok(Ex::Func(self.function(true)?)),
                key::K_ASYNC if matches!(self.after()?, (Tok::Id(key::K_FUNCTION, false), false)) => return Ok(Ex::Func(self.function(true)?)),
                key::K_CLASS => return Ok(Ex::Class(Box::new(self.class()?))),
                key::THIS => Ex::This,
                key::K_NULL => Ex::Null,
                key::K_TRUE => Ex::Bool(true),
                key::K_FALSE => Ex::Bool(false),
                key::K_NEW => {
                    self.next()?;
                    if self.eat(".")? {
                        self.need_word(key::K_TARGET)?;
                        return Ok(Ex::NewTarget);
                    }
                    let from = self.from;
                    let f = self.primary()?;
                    let f = self.tail(f, false, from)?;
                    let l = if self.is("(") { self.arguments()? } else { Vec::new() };
                    return Ok(Ex::New(Box::new(f), l));
                }
                key::K_SUPER => {
                    self.next()?;
                    if self.is("(") {
                        return Ok(Ex::SuperCall(self.arguments()?));
                    }
                    if self.eat("[")? {
                        let k = self.expression()?;
                        self.need("]")?;
                        return Ok(Ex::SuperAt(Box::new(k)));
                    }
                    self.need(".")?;
                    let Tok::Id(k, _) = self.tok else { return self.odd() };
                    Ex::SuperDot(k)
                }
                key::K_IMPORT => {
                    self.next()?;
                    if self.eat(".")? {
                        self.need_word(key::K_META)?;
                        return Ok(Ex::Meta);
                    }
                    self.need("(")?;
                    let e = self.assign()?;
                    if self.eat(",")? && !self.is(")") {
                        self.assign()?;
                        self.eat(",")?;
                    }
                    self.need(")")?;
                    return Ok(Ex::Import(Box::new(e)));
                }
                k if reserved(k) => return self.odd(),
                k => Ex::Id(k),
            },
            Tok::P(c) if c == p("(") => {
                self.next()?;
                let no_in = std::mem::take(&mut self.no_in);
                let mut l = Vec::new();
                let mut arrow = false;
                while !self.is(")") {
                    if self.eat("...")? {
                        l.push(Ex::Spread(Box::new(self.assign()?)));
                        arrow = true;
                    } else {
                        l.push(self.assign()?);
                    }
                    if !self.is(")") {
                        self.need(",")?;
                        arrow |= self.is(")");
                    }
                }
                arrow |= l.is_empty();
                self.next()?;
                self.no_in = no_in;
                if arrow {
                    return if self.is("=>") { self.arrow(l, false, from) } else { self.odd() };
                }
                if self.is("=>") {
                    return self.arrow(l, false, from);
                }
                return Ok(Ex::Paren(Box::new(if l.len() == 1 { l.remove(0) } else { Ex::Seq(l) })));
            }
            Tok::P(c) if c == p("[") => return self.array(),
            Tok::P(c) if c == p("{") => return self.object(),
            Tok::P(c) if c == p("/") || c == p("/=") => {
                let mut i = from + 1;
                let mut set = false;
                loop {
                    match self.peek(i) {
                        b'\\' => i += 1,
                        b'[' => set = true,
                        b']' => set = false,
                        b'/' if !set => break,
                        b'\n' | 0 => return self.fail("a regular expression does not end"),
                        _ => {}
                    }
                    i += 1;
                }
                let mut e = i + 1;
                while let Some(c) = self.char_at(e).filter(|c| is_part(*c)) {
                    e += c.len_utf8();
                }
                let r = Ex::Regex(self.text[from + 1..i].into(), self.text[i + 1..e].into());
                self.to = e;
                r
            }
            _ => return self.odd(),
        };
        self.next()?;
        Ok(e)
    }
}
