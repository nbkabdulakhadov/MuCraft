//! Spreadsheet formulas, for cells that were saved without their results
//! and for the rules of conditional formats.

use super::numfmt;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Value {
    #[default]
    Empty,
    Num(f64),
    Text(Arc<str>),
    Bool(bool),
    Error(&'static str),
}

const VALUE: Value = Value::Error("#VALUE!");
const NA: Value = Value::Error("#N/A");
const DIV: Value = Value::Error("#DIV/0!");
const REF: Value = Value::Error("#REF!");
const NAME: Value = Value::Error("#NAME?");
const NUM: Value = Value::Error("#NUM!");

pub fn error_code(s: &str) -> &'static str {
    ["#VALUE!", "#N/A", "#DIV/0!", "#REF!", "#NAME?", "#NUM!", "#NULL!", "#SPILL!", "#CALC!"].into_iter().find(|e| *e == s).unwrap_or("#VALUE!")
}

/// Where formulas find cells.
pub trait Cells {
    fn sheet(&self, name: &str) -> Option<usize>;
    /// The saved value, or the formula to work out.
    fn cell(&self, sheet: usize, row: u32, col: u32) -> Content<'_>;
    /// Used rows and columns.
    fn extent(&self, sheet: usize) -> (u32, u32);
    /// The formula behind a name.
    fn name(&self, name: &str) -> Option<&str>;
    fn base1904(&self) -> bool;
}

pub enum Content<'a> {
    Value(Value),
    /// A formula, and how far its references are moved.
    Formula(&'a str, i64, i64),
}

#[derive(Clone, Debug)]
struct Ref {
    sheet: Option<String>,
    /// Row and column with whether each is fixed; `None` for whole columns
    /// or rows.
    row: Option<(i64, bool)>,
    col: Option<(i64, bool)>,
}

#[derive(Clone, Debug)]
enum Expr {
    Const(Value),
    Ref(Ref),
    Range(Ref, Ref),
    Name(String),
    Call(String, Vec<Expr>),
    Unary(char, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Array(Vec<Vec<Expr>>),
    Missing,
    Union(Vec<Expr>),
}

// --- parsing -------------------------------------------------------------

struct Parser<'a> {
    s: &'a [u8],
    src: &'a str,
    i: usize,
    depth: u32,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace()) {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> u8 {
        self.space();
        self.s.get(self.i).copied().unwrap_or(0)
    }

    fn eat(&mut self, t: &str) -> bool {
        self.space();
        let ok = self.s[self.i..].starts_with(t.as_bytes());
        if ok {
            self.i += t.len();
        }
        ok
    }

    fn expr(&mut self, level: u8) -> Option<Expr> {
        self.depth += 1;
        if self.depth > 200 {
            return None;
        }
        const OPS: [&[&str]; 5] = [&["<=", ">=", "<>", "=", "<", ">"], &["&"], &["+", "-"], &["*", "/"], &["^"]];
        let r = if level as usize == OPS.len() {
            self.unary()
        } else {
            let mut a = self.expr(level + 1)?;
            'more: loop {
                for op in OPS[level as usize] {
                    if self.eat(op) {
                        let b = self.expr(level + 1)?;
                        a = Expr::Binary(op, Box::new(a), Box::new(b));
                        continue 'more;
                    }
                }
                break;
            }
            Some(a)
        };
        self.depth -= 1;
        r
    }

    fn unary(&mut self) -> Option<Expr> {
        match self.peek() {
            b'-' => {
                self.i += 1;
                return Some(Expr::Unary('-', Box::new(self.unary()?)));
            }
            b'+' | b'@' => {
                self.i += 1;
                return self.unary();
            }
            _ => {}
        }
        let mut a = self.primary()?;
        while self.eat("%") {
            a = Expr::Unary('%', Box::new(a));
        }
        Some(a)
    }

    fn primary(&mut self) -> Option<Expr> {
        let c = self.peek();
        match c {
            b'(' => {
                self.i += 1;
                let mut v = vec![self.expr(0)?];
                while self.eat(",") {
                    v.push(self.expr(0)?);
                }
                self.eat(")").then(|| if v.len() == 1 { v.pop().unwrap() } else { Expr::Union(v) })
            }
            b'"' => {
                let mut t = String::new();
                let mut it = self.src[self.i + 1..].char_indices().peekable();
                while let Some((k, ch)) = it.next() {
                    if ch == '"' {
                        if it.peek().is_some_and(|n| n.1 == '"') {
                            it.next();
                        } else {
                            self.i += k + 2;
                            return Some(Expr::Const(Value::Text(t.into())));
                        }
                    }
                    t.push(ch);
                }
                None
            }
            b'{' => {
                self.i += 1;
                let mut rows = vec![Vec::new()];
                loop {
                    rows.last_mut().unwrap().push(self.unary()?);
                    if self.eat(",") {
                        continue;
                    }
                    if self.eat(";") {
                        rows.push(Vec::new());
                        continue;
                    }
                    return self.eat("}").then_some(Expr::Array(rows));
                }
            }
            b'#' => {
                let e = ["#VALUE!", "#N/A", "#DIV/0!", "#REF!", "#NAME?", "#NUM!", "#NULL!"].into_iter().find(|e| self.src[self.i..].starts_with(e))?;
                self.i += e.len();
                Some(Expr::Const(Value::Error(error_code(e))))
            }
            b'0'..=b'9' | b'.' => {
                // A number, unless it is a range of whole rows (1:3).
                let s = self.i;
                while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                    self.i += 1;
                }
                if self.s.get(self.i) == Some(&b':') {
                    self.i = s;
                    return self.reference(None);
                }
                if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
                    let mut k = self.i + 1;
                    if matches!(self.s.get(k), Some(b'+' | b'-')) {
                        k += 1;
                    }
                    if self.s.get(k).is_some_and(|c| c.is_ascii_digit()) {
                        while self.s.get(k).is_some_and(|c| c.is_ascii_digit()) {
                            k += 1;
                        }
                        self.i = k;
                    }
                }
                self.src[s..self.i].parse().ok().map(|v| Expr::Const(Value::Num(v)))
            }
            b'\'' => {
                let mut name = String::new();
                let mut it = self.src[self.i + 1..].char_indices().peekable();
                while let Some((k, ch)) = it.next() {
                    if ch == '\'' {
                        if it.peek().is_some_and(|n| n.1 == '\'') {
                            it.next();
                        } else {
                            self.i += k + 2;
                            break;
                        }
                    }
                    name.push(ch);
                }
                self.eat("!").then_some(())?;
                self.reference(Some(name))
            }
            _ => {
                let s = self.i;
                if let Some(r) = self.reference(None) {
                    return Some(r);
                }
                self.i = s;
                let rest = &self.src[s..];
                let n = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | '?'))).unwrap_or(rest.len());
                if n == 0 {
                    return None;
                }
                let word = rest[..n].to_string();
                self.i += n;
                if self.s.get(self.i) == Some(&b'!') {
                    self.i += 1;
                    return self.reference(Some(word));
                }
                if self.s.get(self.i) == Some(&b'(') {
                    self.i += 1;
                    let mut args = Vec::new();
                    if self.eat(")") {
                        return Some(Expr::Call(fn_name(&word), args));
                    }
                    loop {
                        args.push(if matches!(self.peek(), b',' | b')') { Expr::Missing } else { self.expr(0)? });
                        if self.eat(")") {
                            return Some(Expr::Call(fn_name(&word), args));
                        }
                        self.eat(",").then_some(())?;
                    }
                }
                match word.to_ascii_uppercase().as_str() {
                    "TRUE" => Some(Expr::Const(Value::Bool(true))),
                    "FALSE" => Some(Expr::Const(Value::Bool(false))),
                    _ => Some(Expr::Name(word)),
                }
            }
        }
    }

    /// `A1`, `$A$1:B2`, `A:C`, `1:3`.
    fn reference(&mut self, sheet: Option<String>) -> Option<Expr> {
        if sheet.is_some() && self.src[self.i..].starts_with("#REF!") {
            self.i += 5;
            return Some(Expr::Const(REF));
        }
        let a = self.corner(sheet.clone());
        let Some(a) = a else {
            // A name that belongs to a sheet.
            sheet?;
            let rest = &self.src[self.i..];
            let n = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.'))).unwrap_or(rest.len());
            self.i += n;
            return (n > 0).then(|| Expr::Name(rest[..n].to_string()));
        };
        if self.s.get(self.i) == Some(&b':') {
            let save = self.i;
            self.i += 1;
            if let Some(b) = self.corner(sheet) {
                if a.row.is_some() == b.row.is_some() && a.col.is_some() == b.col.is_some() {
                    return Some(Expr::Range(a, b));
                }
            }
            self.i = save;
        }
        (a.row.is_some() && a.col.is_some()).then_some(Expr::Ref(a))
    }

    fn corner(&mut self, sheet: Option<String>) -> Option<Ref> {
        let start = self.i;
        let mut k = self.i;
        let fixed_col = self.s.get(k) == Some(&b'$');
        k += fixed_col as usize;
        let c0 = k;
        while self.s.get(k).is_some_and(|c| c.is_ascii_alphabetic()) {
            k += 1;
        }
        let letters = &self.s[c0..k];
        let mut fixed_row = false;
        if letters.is_empty() {
            fixed_row = fixed_col;
        } else if self.s.get(k) == Some(&b'$') {
            fixed_row = true;
            k += 1;
        }
        let r0 = k;
        while self.s.get(k).is_some_and(|c| c.is_ascii_digit()) {
            k += 1;
        }
        let digits = &self.src[r0..k];
        // Not a word that goes on.
        let next = self.src[k..].chars().next();
        if next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '(' | '.' | '!')) || letters.len() > 3 || letters.is_empty() && digits.is_empty() {
            return None;
        }
        if fixed_row && digits.is_empty() && !letters.is_empty() {
            return None;
        }
        let col = (!letters.is_empty()).then(|| (letters.iter().fold(0i64, |a, c| a * 26 + (c.to_ascii_uppercase() - b'A') as i64 + 1) - 1, fixed_col));
        let row = if digits.is_empty() { None } else { Some((digits.parse::<i64>().ok()?.checked_sub(1).filter(|r| *r >= 0)?, fixed_row)) };
        if (row.is_none() || col.is_none()) && self.s.get(k) != Some(&b':') && self.s.get(start.wrapping_sub(1)) != Some(&b':') {
            return None;
        }
        self.i = k;
        Some(Ref { sheet, row, col })
    }
}

fn fn_name(w: &str) -> String {
    let u = w.to_ascii_uppercase();
    u.strip_prefix("_XLFN.").map(|s| s.trim_start_matches("_XLWS.").to_string()).unwrap_or(u)
}

fn parse(f: &str) -> Option<Expr> {
    let f = f.trim().trim_start_matches('=');
    let mut p = Parser { s: f.as_bytes(), src: f, i: 0, depth: 0 };
    let e = p.expr(0)?;
    (p.peek() == 0).then_some(e)
}

// --- working out ----------------------------------------------------------

/// What an expression comes to: one value, several, or cells.
#[derive(Clone, Debug)]
enum Got {
    One(Value),
    Many(Vec<Vec<Value>>),
    /// Sheet, first row and column, last row and column.
    Area(usize, u32, u32, u32, u32),
}

pub struct Calc<'a> {
    cells: &'a dyn Cells,
    known: RefCell<HashMap<(usize, u32, u32), Value>>,
    busy: RefCell<HashSet<(usize, u32, u32)>>,
    parsed: RefCell<HashMap<String, Option<Arc<Expr>>>>,
    /// Cells looked at, which bounds the work of hostile files.
    steps: Cell<u64>,
    depth: Cell<u32>,
}

#[derive(Clone, Copy)]
struct At {
    sheet: usize,
    row: u32,
    col: u32,
    /// How far relative references are moved.
    dr: i64,
    dc: i64,
}

const MAX_STEPS: u64 = 200_000_000;

impl<'a> Calc<'a> {
    pub fn new(cells: &'a dyn Cells) -> Calc<'a> {
        Calc { cells, known: RefCell::default(), busy: RefCell::default(), parsed: RefCell::default(), steps: Cell::new(0), depth: Cell::new(0) }
    }

    pub fn value(&self, sheet: usize, row: u32, col: u32) -> Value {
        self.steps.set(self.steps.get() + 1);
        match self.cells.cell(sheet, row, col) {
            Content::Value(v) => v,
            Content::Formula(f, dr, dc) => {
                let key = (sheet, row, col);
                if let Some(v) = self.known.borrow().get(&key) {
                    return v.clone();
                }
                if self.steps.get() > MAX_STEPS || self.depth.get() > 400 || !self.busy.borrow_mut().insert(key) {
                    return Value::Num(0.0);
                }
                let v = self.eval(f, sheet, row, col, dr, dc);
                self.busy.borrow_mut().remove(&key);
                self.known.borrow_mut().insert(key, v.clone());
                v
            }
        }
    }

    /// Works a formula out for a cell.
    pub fn eval(&self, f: &str, sheet: usize, row: u32, col: u32, dr: i64, dc: i64) -> Value {
        let e = self.parsed.borrow_mut().entry(f.to_string()).or_insert_with(|| parse(f).map(Arc::new)).clone();
        let Some(e) = e else { return NAME };
        let at = At { sheet, row, col, dr, dc };
        let g = self.run(&e, at);
        match self.single(g, at) {
            Value::Empty => Value::Num(0.0),
            v => v,
        }
    }

    fn area(&self, a: &Ref, b: &Ref, at: At) -> Option<Got> {
        let sheet = match &a.sheet {
            Some(n) => self.cells.sheet(n)?,
            None => at.sheet,
        };
        let move_by = |v: Option<(i64, bool)>, d: i64| v.map(|(x, fixed)| if fixed { x } else { x + d });
        let (er, ec) = self.cells.extent(sheet);
        let (r0, r1) = (move_by(a.row, at.dr).unwrap_or(0), move_by(b.row, at.dr).unwrap_or(er as i64));
        let (c0, c1) = (move_by(a.col, at.dc).unwrap_or(0), move_by(b.col, at.dc).unwrap_or(ec as i64));
        let (r0, r1, c0, c1) = (r0.min(r1), r0.max(r1), c0.min(c1), c0.max(c1));
        (r0 >= 0 && c0 >= 0 && r1 < 1 << 21 && c1 < 1 << 15).then_some(Got::Area(sheet, r0 as u32, c0 as u32, r1 as u32, c1 as u32))
    }

    fn run(&self, e: &Expr, at: At) -> Got {
        self.depth.set(self.depth.get() + 1);
        let r = if self.depth.get() > 500 { Got::One(VALUE) } else { self.run_in(e, at) };
        self.depth.set(self.depth.get() - 1);
        r
    }

    fn run_in(&self, e: &Expr, at: At) -> Got {
        match e {
            Expr::Const(v) => Got::One(v.clone()),
            Expr::Missing => Got::One(Value::Empty),
            Expr::Ref(r) => self.area(r, r, at).unwrap_or(Got::One(REF)),
            Expr::Range(a, b) => self.area(a, b, at).unwrap_or(Got::One(REF)),
            Expr::Union(v) => Got::Many(vec![v.iter().flat_map(|x| self.flat(self.run(x, at))).collect()]),
            Expr::Name(n) => match self.cells.name(n) {
                Some(f) => {
                    let e = self.parsed.borrow_mut().entry(f.to_string()).or_insert_with(|| parse(f).map(Arc::new)).clone();
                    e.map_or(Got::One(NAME), |e| self.run(&e, At { dr: 0, dc: 0, ..at }))
                }
                None => Got::One(NAME),
            },
            Expr::Array(rows) => Got::Many(rows.iter().map(|r| r.iter().map(|x| self.one(x, at)).collect()).collect()),
            Expr::Unary(op, a) => {
                let op = *op;
                self.map1(self.run(a, at), |v| match number(&v) {
                    Ok(n) => Value::Num(if op == '-' { -n } else { n / 100.0 }),
                    Err(e) => e,
                })
            }
            Expr::Binary(op, a, b) => self.map2(self.run(a, at), self.run(b, at), |x, y| binary(op, x, y)),
            Expr::Call(f, args) => self.call(f, args, at),
        }
    }

    /// The values of something as rows; big areas only as far as used.
    fn rows(&self, g: Got) -> Vec<Vec<Value>> {
        match g {
            Got::One(v) => vec![vec![v]],
            Got::Many(m) => m,
            Got::Area(s, r0, c0, r1, c1) => {
                let (er, ec) = self.cells.extent(s);
                let (r1, c1) = (r1.min(er.max(r0)), c1.min(ec.max(c0)));
                if self.steps.get() > MAX_STEPS {
                    return vec![vec![VALUE]];
                }
                (r0..=r1).map(|r| (c0..=c1).map(|c| self.value(s, r, c)).collect()).collect()
            }
        }
    }

    fn flat(&self, g: Got) -> Vec<Value> {
        self.rows(g).into_iter().flatten().collect()
    }

    /// One value: of an area, the one in the row or column of the formula.
    fn single(&self, g: Got, at: At) -> Value {
        match g {
            Got::One(v) => v,
            Got::Many(m) => m.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default(),
            Got::Area(s, r0, c0, r1, c1) => {
                let r = if r0 == r1 { r0 } else if (r0..=r1).contains(&at.row) { at.row } else { r0 };
                let c = if c0 == c1 { c0 } else if (c0..=c1).contains(&at.col) { at.col } else { c0 };
                self.value(s, r, c)
            }
        }
    }

    fn one(&self, e: &Expr, at: At) -> Value {
        let g = self.run(e, at);
        self.single(g, at)
    }

    fn map1(&self, g: Got, f: impl Fn(Value) -> Value) -> Got {
        match g {
            Got::One(v) => Got::One(f(v)),
            Got::Area(s, r, c, r1, c1) if r == r1 && c == c1 => Got::One(f(self.value(s, r, c))),
            g => Got::Many(self.rows(g).into_iter().map(|r| r.into_iter().map(&f).collect()).collect()),
        }
    }

    fn map2(&self, a: Got, b: Got, f: impl Fn(Value, Value) -> Value) -> Got {
        let small = |g: &Got| matches!(g, Got::One(_)) || matches!(g, Got::Area(_, r, c, r1, c1) if r == r1 && c == c1);
        if small(&a) && small(&b) {
            let at = At { sheet: 0, row: 0, col: 0, dr: 0, dc: 0 };
            return Got::One(f(self.single(a, at), self.single(b, at)));
        }
        let (a, b) = (self.rows(a), self.rows(b));
        let width = |m: &Vec<Vec<Value>>| m.first().map_or(0, |r| r.len());
        let (h, w) = (a.len().max(b.len()), width(&a).max(width(&b)));
        let pick = |m: &Vec<Vec<Value>>, r: usize, c: usize| -> Value {
            let r = if m.len() == 1 { 0 } else { r };
            let row = m.get(r);
            let c = if row.is_some_and(|r| r.len() == 1) { 0 } else { c };
            row.and_then(|r| r.get(c)).cloned().unwrap_or(NA)
        };
        Got::Many((0..h).map(|r| (0..w).map(|c| f(pick(&a, r, c), pick(&b, r, c))).collect()).collect())
    }

    /// Numbers among arguments: text and logical values count only when
    /// given directly.
    fn numbers(&self, args: &[Expr], at: At) -> Result<Vec<f64>, Value> {
        let mut out = Vec::new();
        for a in args {
            match self.run(a, at) {
                Got::One(v) => match v {
                    Value::Empty => {}
                    v => out.push(number(&v)?),
                },
                g => {
                    for v in self.flat(g) {
                        match v {
                            Value::Num(n) => out.push(n),
                            Value::Error(e) => return Err(Value::Error(e)),
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn call(&self, f: &str, args: &[Expr], at: At) -> Got {
        match self.special(f, args, at) {
            Some(g) => g,
            None => Got::One(self.plain(f, args, at).unwrap_or_else(|e| e)),
        }
    }

    /// Functions that do not simply take values, or may give several.
    fn special(&self, f: &str, args: &[Expr], at: At) -> Option<Got> {
        let one = |i: usize| args.get(i).map_or(Value::Empty, |a| self.one(a, at));
        let int = |i: usize, d: i64| if i < args.len() && !matches!(args[i], Expr::Missing) { number(&one(i)).map(|n| n as i64).unwrap_or(d) } else { d };
        Some(match f {
            "IF" => {
                let c = self.run(args.first()?, at);
                if let Got::Many(_) = &c {
                    let (a, b) = (args.get(1).map_or(Got::One(Value::Bool(true)), |a| self.run(a, at)), args.get(2).map_or(Got::One(Value::Bool(false)), |a| self.run(a, at)));
                    let (c, a, b) = (self.rows(c), self.rows(a), self.rows(b));
                    let pick = |m: &Vec<Vec<Value>>, r: usize, k: usize| m.get(if m.len() == 1 { 0 } else { r }).and_then(|x| x.get(if x.len() == 1 { 0 } else { k })).cloned().unwrap_or(NA);
                    return Some(Got::Many(
                        c.iter()
                            .enumerate()
                            .map(|(r, row)| {
                                row.iter()
                                    .enumerate()
                                    .map(|(k, v)| match truth(v) {
                                        Ok(true) => pick(&a, r, k),
                                        Ok(false) => pick(&b, r, k),
                                        Err(e) => e,
                                    })
                                    .collect()
                            })
                            .collect(),
                    ));
                }
                match truth(&self.single(c, at)) {
                    Ok(true) => args.get(1).map_or(Got::One(Value::Bool(true)), |a| self.run(a, at)),
                    Ok(false) => args.get(2).map_or(Got::One(Value::Bool(false)), |a| self.run(a, at)),
                    Err(e) => Got::One(e),
                }
            }
            "IFS" => {
                for p in args.chunks(2) {
                    match truth(&self.one(&p[0], at)) {
                        Ok(true) => return p.get(1).map(|a| self.run(a, at)),
                        Ok(false) => {}
                        Err(e) => return Some(Got::One(e)),
                    }
                }
                Got::One(NA)
            }
            "SWITCH" => {
                let v = one(0);
                let rest = &args[1.min(args.len())..];
                for p in rest.chunks(2) {
                    if p.len() == 1 {
                        return Some(self.run(&p[0], at));
                    }
                    if compare(&v, &self.one(&p[0], at)) == std::cmp::Ordering::Equal {
                        return Some(self.run(&p[1], at));
                    }
                }
                Got::One(NA)
            }
            "IFERROR" | "IFNA" => {
                let g = self.run(args.first()?, at);
                let bad = |v: &Value| if f == "IFNA" { *v == NA } else { matches!(v, Value::Error(_)) };
                let alt = one(1);
                self.map1(g, |v| if bad(&v) { alt.clone() } else { v })
            }
            "CHOOSE" => {
                let i = int(0, 0);
                if i < 1 || i as usize >= args.len() { Got::One(VALUE) } else { self.run(&args[i as usize], at) }
            }
            "INDEX" => {
                let g = self.run(args.first()?, at);
                let (mut r, mut c) = (int(1, 0), int(2, 0));
                match g {
                    Got::Area(s, r0, c0, r1, c1) => {
                        if args.len() < 3 && r0 == r1 {
                            (r, c) = (1, r);
                        }
                        if r < 0 || c < 0 || r > (r1 - r0 + 1) as i64 || c > (c1 - c0 + 1) as i64 {
                            return Some(Got::One(REF));
                        }
                        let (a, b) = if r == 0 { (r0, r1) } else { (r0 + r as u32 - 1, r0 + r as u32 - 1) };
                        let (x, y) = if c == 0 { if args.len() < 3 && c0 == c1 { (c0, c0) } else { (c0, c1) } } else { (c0 + c as u32 - 1, c0 + c as u32 - 1) };
                        Got::Area(s, a, x, b, y)
                    }
                    g => {
                        let m = self.rows(g);
                        if args.len() < 3 && m.len() == 1 {
                            (r, c) = (1, r);
                        }
                        Got::One(m.get((r.max(1) - 1) as usize).and_then(|x| x.get((c.max(1) - 1) as usize)).cloned().unwrap_or(REF))
                    }
                }
            }
            "OFFSET" => match self.run(args.first()?, at) {
                Got::Area(s, r0, c0, r1, c1) => {
                    let (r, c) = (r0 as i64 + int(1, 0), c0 as i64 + int(2, 0));
                    let (h, w) = (int(3, (r1 - r0 + 1) as i64), int(4, (c1 - c0 + 1) as i64));
                    if r < 0 || c < 0 || h < 1 || w < 1 || r + h > 1 << 21 || c + w > 1 << 15 { Got::One(REF) } else { Got::Area(s, r as u32, c as u32, (r + h - 1) as u32, (c + w - 1) as u32) }
                }
                _ => Got::One(REF),
            },
            "INDIRECT" => match parse(&text(&one(0))) {
                Some(e @ (Expr::Ref(_) | Expr::Range(..) | Expr::Name(_))) => self.run(&e, At { dr: 0, dc: 0, ..at }),
                _ => Got::One(REF),
            },
            "ROW" | "COLUMN" => match args.first().map(|a| self.run(a, at)) {
                Some(Got::Area(_, r0, c0, r1, c1)) => {
                    if f == "ROW" && r1 > r0 && r1 - r0 < 100_000 {
                        Got::Many((r0..=r1).map(|r| vec![Value::Num(r as f64 + 1.0)]).collect())
                    } else if f == "COLUMN" && c1 > c0 {
                        Got::Many(vec![(c0..=c1).map(|c| Value::Num(c as f64 + 1.0)).collect()])
                    } else {
                        Got::One(Value::Num(if f == "ROW" { r0 } else { c0 } as f64 + 1.0))
                    }
                }
                None => Got::One(Value::Num(if f == "ROW" { at.row } else { at.col } as f64 + 1.0)),
                _ => Got::One(VALUE),
            },
            "ROWS" | "COLUMNS" => match self.run(args.first()?, at) {
                Got::Area(_, r0, c0, r1, c1) => Got::One(Value::Num(if f == "ROWS" { r1 - r0 } else { c1 - c0 } as f64 + 1.0)),
                g => {
                    let m = self.rows(g);
                    Got::One(Value::Num(if f == "ROWS" { m.len() } else { m.first().map_or(0, |r| r.len()) } as f64))
                }
            },
            "TRANSPOSE" => {
                let m = self.rows(self.run(args.first()?, at));
                let w = m.first().map_or(0, |r| r.len());
                Got::Many((0..w).map(|c| m.iter().map(|r| r.get(c).cloned().unwrap_or_default()).collect()).collect())
            }
            "ISERROR" | "ISERR" | "ISNA" | "ISNUMBER" | "ISTEXT" | "ISBLANK" | "ISLOGICAL" | "ISNONTEXT" => {
                let g = self.run(args.first()?, at);
                self.map1(g, |v| {
                    Value::Bool(match f {
                        "ISERROR" => matches!(v, Value::Error(_)),
                        "ISERR" => matches!(v, Value::Error(_)) && v != NA,
                        "ISNA" => v == NA,
                        "ISNUMBER" => matches!(v, Value::Num(_)),
                        "ISTEXT" => matches!(v, Value::Text(_)),
                        "ISBLANK" => v == Value::Empty,
                        "ISLOGICAL" => matches!(v, Value::Bool(_)),
                        _ => !matches!(v, Value::Text(_)),
                    })
                })
            }
            "ABS" | "INT" | "SQRT" | "EXP" | "LN" | "SIGN" | "LEN" | "UPPER" | "LOWER" | "TRIM" | "VALUE" | "N" | "YEAR" | "MONTH" | "DAY" | "NOT" => {
                let g = self.run(args.first()?, at);
                let base = self.cells.base1904();
                self.map1(g, |v| simple(f, v, base))
            }
            "SUMPRODUCT" => {
                let mut all: Option<Vec<Vec<f64>>> = None;
                for a in args {
                    let m: Vec<Vec<f64>> = self.rows(self.run(a, at)).into_iter().map(|r| r.into_iter().map(|v| if let Value::Num(n) = v { n } else { 0.0 }).collect()).collect();
                    all = Some(match all {
                        None => m,
                        Some(x) => {
                            if x.len() != m.len() || x.first().map(|r| r.len()) != m.first().map(|r| r.len()) {
                                return Some(Got::One(VALUE));
                            }
                            x.into_iter().zip(m).map(|(a, b)| a.into_iter().zip(b).map(|(p, q)| p * q).collect()).collect()
                        }
                    });
                }
                Got::One(Value::Num(all.into_iter().flatten().flatten().sum()))
            }
            _ => return None,
        })
    }

    #[allow(clippy::too_many_lines)]
    fn plain(&self, f: &str, args: &[Expr], at: At) -> Result<Value, Value> {
        let one = |i: usize| args.get(i).map_or(Value::Empty, |a| self.one(a, at));
        let given = |i: usize| i < args.len() && !matches!(args[i], Expr::Missing);
        let num = |i: usize| number(&one(i));
        let or = |i: usize, d: f64| if given(i) { number(&one(i)) } else { Ok(d) };
        let txt = |i: usize| match one(i) {
            Value::Error(e) => Err(Value::Error(e)),
            v => Ok(text(&v)),
        };
        let all = |i: usize| args.get(i).map(|a| self.flat(self.run(a, at))).unwrap_or_default();
        let ok = |v: f64| if v.is_finite() { Ok(Value::Num(v)) } else { Err(NUM) };
        let say = |s: String| Ok(Value::Text(s.into()));
        let base = self.cells.base1904();
        match f {
            "SUM" => ok(self.numbers(args, at)?.iter().sum()),
            "AVERAGE" => {
                let v = self.numbers(args, at)?;
                if v.is_empty() { Err(DIV) } else { ok(v.iter().sum::<f64>() / v.len() as f64) }
            }
            "MIN" => ok(self.numbers(args, at)?.into_iter().reduce(f64::min).unwrap_or(0.0)),
            "MAX" => ok(self.numbers(args, at)?.into_iter().reduce(f64::max).unwrap_or(0.0)),
            "PRODUCT" => ok(self.numbers(args, at)?.iter().product()),
            "SUMSQ" => ok(self.numbers(args, at)?.iter().map(|v| v * v).sum()),
            "COUNT" => ok((0..args.len()).flat_map(all).filter(|v| matches!(v, Value::Num(_))).count() as f64),
            "COUNTA" => ok((0..args.len()).flat_map(all).filter(|v| *v != Value::Empty).count() as f64),
            "COUNTBLANK" => ok(all(0).iter().filter(|v| **v == Value::Empty || matches!(v, Value::Text(t) if t.is_empty())).count() as f64),
            "SUBTOTAL" | "AGGREGATE" => {
                let k = num(0)? as i32 % 100;
                let rest = if f == "AGGREGATE" { &args[2.min(args.len())..] } else { &args[1.min(args.len())..] };
                let name = ["AVERAGE", "COUNT", "COUNTA", "MAX", "MIN", "PRODUCT", "STDEV", "STDEVP", "SUM", "VAR", "VARP"].get((k - 1).max(0) as usize).ok_or(VALUE)?;
                self.plain(name, rest, at)
            }
            "MEDIAN" => {
                let mut v = self.numbers(args, at)?;
                v.sort_by(f64::total_cmp);
                let n = v.len();
                if n == 0 { Err(NUM) } else { ok((v[(n - 1) / 2] + v[n / 2]) / 2.0) }
            }
            "MODE" | "MODE.SNGL" => {
                let v = self.numbers(args, at)?;
                let best = v.iter().map(|x| (v.iter().filter(|y| *y == x).count(), *x)).fold((1, None), |b, (n, x)| if n > b.0 { (n, Some(x)) } else { b });
                best.1.map(Value::Num).ok_or(NA)
            }
            "VAR" | "VAR.S" | "VARP" | "VAR.P" | "STDEV" | "STDEV.S" | "STDEVP" | "STDEV.P" => {
                let v = self.numbers(args, at)?;
                let whole = matches!(f, "VARP" | "VAR.P" | "STDEVP" | "STDEV.P");
                let n = v.len() as f64 - if whole { 0.0 } else { 1.0 };
                if n <= 0.0 {
                    return Err(DIV);
                }
                let m = v.iter().sum::<f64>() / v.len() as f64;
                let x = v.iter().map(|a| (a - m) * (a - m)).sum::<f64>() / n;
                ok(if f.starts_with("VAR") { x } else { x.sqrt() })
            }
            "LARGE" | "SMALL" => {
                let mut v: Vec<f64> = all(0).iter().filter_map(|v| if let Value::Num(n) = v { Some(*n) } else { None }).collect();
                v.sort_by(f64::total_cmp);
                if f == "LARGE" {
                    v.reverse();
                }
                v.get((num(1)? as usize).wrapping_sub(1)).map(|n| Value::Num(*n)).ok_or(NUM)
            }
            "PERCENTILE" | "PERCENTILE.INC" | "QUARTILE" | "QUARTILE.INC" => {
                let mut v: Vec<f64> = all(0).iter().filter_map(|v| if let Value::Num(n) = v { Some(*n) } else { None }).collect();
                v.sort_by(f64::total_cmp);
                let k = num(1)? / if f.starts_with('Q') { 4.0 } else { 1.0 };
                if v.is_empty() || !(0.0..=1.0).contains(&k) {
                    return Err(NUM);
                }
                let p = k * (v.len() - 1) as f64;
                let (a, b) = (v[p.floor() as usize], v[p.ceil() as usize]);
                ok(a + (b - a) * p.fract())
            }
            "RANK" | "RANK.EQ" => {
                let x = num(0)?;
                let up = or(2, 0.0)? != 0.0;
                let v: Vec<f64> = all(1).iter().filter_map(|v| if let Value::Num(n) = v { Some(*n) } else { None }).collect();
                if !v.contains(&x) {
                    return Err(NA);
                }
                ok(v.iter().filter(|y| if up { **y < x } else { **y > x }).count() as f64 + 1.0)
            }
            "AND" | "OR" | "XOR" => {
                let mut seen = Vec::new();
                for v in (0..args.len()).flat_map(all) {
                    match v {
                        Value::Empty | Value::Text(_) => {}
                        v => seen.push(truth(&v)?),
                    }
                }
                if seen.is_empty() {
                    return Err(VALUE);
                }
                Ok(Value::Bool(match f {
                    "AND" => seen.iter().all(|b| *b),
                    "OR" => seen.iter().any(|b| *b),
                    _ => seen.iter().filter(|b| **b).count() % 2 == 1,
                }))
            }
            "TRUE" => Ok(Value::Bool(true)),
            "FALSE" => Ok(Value::Bool(false)),
            "NA" => Err(NA),
            // Conditions over ranges.
            "COUNTIF" | "COUNTIFS" | "SUMIF" | "SUMIFS" | "AVERAGEIF" | "AVERAGEIFS" | "MAXIFS" | "MINIFS" => {
                let many = f.ends_with("IFS") && f != "COUNTIFS";
                let (values, tests): (Option<Vec<Value>>, Vec<(Vec<Value>, Value)>) = if many {
                    (Some(all(0)), (1..args.len()).step_by(2).map(|i| (all(i), one(i + 1))).collect())
                } else if f == "COUNTIFS" {
                    (None, (0..args.len()).step_by(2).map(|i| (all(i), one(i + 1))).collect())
                } else if f == "COUNTIF" {
                    (None, vec![(all(0), one(1))])
                } else {
                    // The values start where the third argument does.
                    let v = match (args.get(2).map(|a| self.run(a, at)), args.first().map(|a| self.run(a, at))) {
                        (Some(Got::Area(s, r, c, ..)), Some(Got::Area(_, r0, c0, r1, c1))) => self.flat(Got::Area(s, r, c, r + (r1 - r0), c + (c1 - c0))),
                        (Some(g), _) => self.flat(g),
                        _ => all(0),
                    };
                    (Some(v), vec![(all(0), one(1))])
                };
                let n = tests.iter().map(|t| t.0.len()).max().unwrap_or(0);
                let tests: Vec<(Vec<Value>, Criterion)> = tests.into_iter().map(|(v, c)| (v, Criterion::new(&c))).collect();
                let hits = (0..n).filter(|i| tests.iter().all(|(v, c)| c.holds(v.get(*i).unwrap_or(&Value::Empty))));
                let Some(values) = values else { return ok(hits.count() as f64) };
                let v: Vec<f64> = hits.filter_map(|i| if let Some(Value::Num(n)) = values.get(i) { Some(*n) } else { None }).collect();
                match f {
                    "SUMIF" | "SUMIFS" => ok(v.iter().sum()),
                    "MAXIFS" => ok(v.into_iter().reduce(f64::max).unwrap_or(0.0)),
                    "MINIFS" => ok(v.into_iter().reduce(f64::min).unwrap_or(0.0)),
                    _ if v.is_empty() => Err(DIV),
                    _ => ok(v.iter().sum::<f64>() / v.len() as f64),
                }
            }
            // Mathematics.
            "ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC" => {
                let (x, d) = (num(0)?, or(1, 0.0)?.trunc());
                let k = 10f64.powi(d.clamp(-300.0, 300.0) as i32);
                let y = x.abs() * k;
                let y = match f {
                    "ROUND" => (y * (1.0 + f64::EPSILON * 2.0)).round(),
                    "ROUNDUP" => (y * (1.0 - f64::EPSILON * 2.0)).ceil(),
                    _ => (y * (1.0 + f64::EPSILON * 2.0)).floor(),
                };
                ok((y / k).copysign(x))
            }
            "MROUND" | "CEILING" | "FLOOR" | "CEILING.MATH" | "FLOOR.MATH" => {
                let (x, s) = (num(0)?, or(1, 1.0)?);
                if s == 0.0 {
                    return Ok(Value::Num(0.0));
                }
                let q = x / s;
                ok(if f == "MROUND" { q.round() } else if f.starts_with('C') { (q - 1e-12).ceil() } else { (q + 1e-12).floor() } * s)
            }
            "EVEN" | "ODD" => {
                let x = num(0)?;
                let a = x.abs().ceil();
                let a = if f == "EVEN" { (a / 2.0).ceil() * 2.0 } else { ((a - 1.0) / 2.0).ceil().max(0.0) * 2.0 + 1.0 };
                ok(a.copysign(if x == 0.0 { 1.0 } else { x }))
            }
            "MOD" => {
                let (a, b) = (num(0)?, num(1)?);
                if b == 0.0 { Err(DIV) } else { ok(a - b * (a / b).floor()) }
            }
            "QUOTIENT" => {
                let (a, b) = (num(0)?, num(1)?);
                if b == 0.0 { Err(DIV) } else { ok((a / b).trunc()) }
            }
            "POWER" => ok(num(0)?.powf(num(1)?)),
            "LOG" => ok(num(0)?.ln() / or(1, 10.0)?.ln()),
            "LOG10" => ok(num(0)?.log10()),
            "SIN" => ok(num(0)?.sin()),
            "COS" => ok(num(0)?.cos()),
            "TAN" => ok(num(0)?.tan()),
            "ASIN" => ok(num(0)?.asin()),
            "ACOS" => ok(num(0)?.acos()),
            "ATAN" => ok(num(0)?.atan()),
            "ATAN2" => ok(num(1)?.atan2(num(0)?)),
            "SINH" => ok(num(0)?.sinh()),
            "COSH" => ok(num(0)?.cosh()),
            "TANH" => ok(num(0)?.tanh()),
            "DEGREES" => ok(num(0)?.to_degrees()),
            "RADIANS" => ok(num(0)?.to_radians()),
            "PI" => Ok(Value::Num(std::f64::consts::PI)),
            "FACT" => {
                let n = num(0)?.trunc();
                if !(0.0..=170.0).contains(&n) { Err(NUM) } else { ok((1..=n as u64).map(|v| v as f64).product()) }
            }
            "COMBIN" | "PERMUT" => {
                let (n, k) = (num(0)?.trunc(), num(1)?.trunc());
                if n < k || k < 0.0 || k > 1e6 {
                    return Err(NUM);
                }
                let k = if f == "COMBIN" { k.min(n - k) } else { k };
                ok((0..k as u64).fold(1.0, |a, i| a * (n - i as f64) / if f == "COMBIN" { i as f64 + 1.0 } else { 1.0 }).round())
            }
            "GCD" | "LCM" => {
                let v = self.numbers(args, at)?;
                let gcd = |mut a: f64, mut b: f64| {
                    while b > 0.0 {
                        (a, b) = (b, a % b);
                    }
                    a
                };
                let v: Vec<f64> = v.iter().map(|x| x.trunc().abs()).collect();
                ok(v.into_iter().reduce(|a, b| if f == "GCD" { gcd(a, b) } else if a * b == 0.0 { 0.0 } else { a * b / gcd(a, b) }).unwrap_or(0.0))
            }
            "RAND" => Ok(Value::Num(0.5)),
            "RANDBETWEEN" => num(0).map(Value::Num),
            // Money.
            "PMT" | "FV" | "PV" | "NPER" => {
                let (r, b, c) = (num(0)?, num(1)?, num(2)?);
                let (d, t) = (or(3, 0.0)?, or(4, 0.0)?);
                ok(match f {
                    "PMT" if r == 0.0 => -(c + d) / b,
                    "PMT" => {
                        let q = (1.0 + r).powf(b);
                        -(r * (c * q + d)) / ((q - 1.0) * (1.0 + r * t))
                    }
                    "FV" if r == 0.0 => -(d + c * b),
                    "FV" => {
                        let q = (1.0 + r).powf(b);
                        -(d * q + c * (1.0 + r * t) * (q - 1.0) / r)
                    }
                    "PV" if r == 0.0 => -(d + c * b),
                    "PV" => {
                        let q = (1.0 + r).powf(b);
                        -(d + c * (1.0 + r * t) * (q - 1.0) / r) / q
                    }
                    _ if r == 0.0 => -(c + d) / b,
                    _ => {
                        let k = b * (1.0 + r * t) / r;
                        ((k - d) / (k + c)).ln() / (1.0 + r).ln()
                    }
                })
            }
            "NPV" => {
                let r = num(0)?;
                let v = self.numbers(&args[1.min(args.len())..], at)?;
                ok(v.iter().enumerate().map(|(i, x)| x / (1.0 + r).powi(i as i32 + 1)).sum())
            }
            "IRR" => {
                let v = self.numbers(&args[..1.min(args.len())], at)?;
                let mut r = or(1, 0.1)?;
                for _ in 0..100 {
                    let (y, d) = v.iter().enumerate().fold((0.0, 0.0), |(y, d), (i, x)| (y + x / (1.0f64 + r).powi(i as i32), d - i as f64 * x / (1.0f64 + r).powi(i as i32 + 1)));
                    let n = r - y / d;
                    if !n.is_finite() {
                        return Err(NUM);
                    }
                    if (n - r).abs() < 1e-12 {
                        return ok(n);
                    }
                    r = n;
                }
                Err(NUM)
            }
            // Text.
            "CONCATENATE" | "CONCAT" => {
                let mut s = String::new();
                for v in (0..args.len()).flat_map(all) {
                    if let Value::Error(e) = v {
                        return Err(Value::Error(e));
                    }
                    s.push_str(&text(&v));
                }
                say(s)
            }
            "TEXTJOIN" => {
                let (sep, skip) = (txt(0)?, truth(&one(1))?);
                let v: Vec<String> = (2..args.len()).flat_map(all).map(|v| text(&v)).filter(|s| !skip || !s.is_empty()).collect();
                say(v.join(&sep))
            }
            "LEFT" => say(txt(0)?.chars().take(or(1, 1.0)?.max(0.0) as usize).collect()),
            "RIGHT" => {
                let s: Vec<char> = txt(0)?.chars().collect();
                let n = (or(1, 1.0)?.max(0.0) as usize).min(s.len());
                say(s[s.len() - n..].iter().collect())
            }
            "MID" => {
                let (a, n) = (num(1)?, num(2)?);
                if a < 1.0 || n < 0.0 { Err(VALUE) } else { say(txt(0)?.chars().skip(a as usize - 1).take(n as usize).collect()) }
            }
            "PROPER" => {
                let mut up = true;
                say(txt(0)?
                    .chars()
                    .flat_map(|c| {
                        let o: Vec<char> = if up { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
                        up = !c.is_alphabetic();
                        o
                    })
                    .collect())
            }
            "CLEAN" => say(txt(0)?.chars().filter(|c| *c >= ' ').collect()),
            "SUBSTITUTE" => {
                let (s, a, b) = (txt(0)?, txt(1)?, txt(2)?);
                if a.is_empty() {
                    return say(s);
                }
                if given(3) {
                    let n = num(3)? as usize;
                    let at = s.match_indices(&a).nth(n.wrapping_sub(1)).map(|m| m.0);
                    return say(at.map_or(s.clone(), |i| format!("{}{b}{}", &s[..i], &s[i + a.len()..])));
                }
                say(s.replace(&a, &b))
            }
            "REPLACE" => {
                let s: Vec<char> = txt(0)?.chars().collect();
                let a = (num(1)?.max(1.0) as usize - 1).min(s.len());
                let b = (a + num(2)?.max(0.0) as usize).min(s.len());
                say(s[..a].iter().collect::<String>() + &txt(3)? + &s[b..].iter().collect::<String>())
            }
            "REPT" => say(txt(0)?.repeat((num(1)?.max(0.0) as usize).min(32_767))),
            "FIND" | "SEARCH" => {
                let (mut a, mut b) = (txt(0)?, txt(1)?);
                if f == "SEARCH" {
                    (a, b) = (a.to_lowercase(), b.to_lowercase());
                }
                let from = or(2, 1.0)?.max(1.0) as usize - 1;
                let skip = b.char_indices().nth(from).map_or(b.len(), |c| c.0);
                let i = b[skip..].find(&a).ok_or(VALUE)?;
                ok((b[..skip + i].chars().count() + 1) as f64)
            }
            "EXACT" => Ok(Value::Bool(txt(0)? == txt(1)?)),
            "TEXT" => match one(0) {
                Value::Error(e) => Err(Value::Error(e)),
                v => match number(&v) {
                    Ok(n) if v != Value::Text("".into()) => say(numfmt::format(&txt(1)?, n, base).text),
                    _ => say(numfmt::format_text(&txt(1)?, &text(&v))),
                },
            },
            "T" => Ok(match one(0) {
                v @ Value::Text(_) => v,
                _ => Value::Text("".into()),
            }),
            "CHAR" | "UNICHAR" => say(char::from_u32(num(0)? as u32).map(String::from).ok_or(VALUE)?),
            "CODE" | "UNICODE" => txt(0)?.chars().next().map(|c| Value::Num(c as u32 as f64)).ok_or(VALUE),
            "FIXED" | "DOLLAR" => {
                let d = or(1, 2.0)?.clamp(0.0, 30.0) as usize;
                let code = format!("{}{}{}", if f == "DOLLAR" { "$" } else { "" }, "#,##0", if d > 0 { format!(".{}", "0".repeat(d)) } else { String::new() });
                say(numfmt::format(&code, num(0)?, base).text)
            }
            "HYPERLINK" => Ok(if given(1) { one(1) } else { one(0) }),
            // Dates.
            "TODAY" | "NOW" => {
                let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                let v = s / 86_400.0 + if base { 24_107.0 } else { 25_569.0 };
                ok(if f == "TODAY" { v.floor() } else { v })
            }
            "DATE" => ok(serial(num(0)? as i64, num(1)? as i64, num(2)? as i64, base)),
            "TIME" => ok(((num(0)? * 3600.0 + num(1)? * 60.0 + num(2)?) / 86_400.0).rem_euclid(1.0)),
            "HOUR" | "MINUTE" | "SECOND" => {
                let s = (num(0)?.rem_euclid(1.0) * 86_400.0).round() as i64 % 86_400;
                ok(match f {
                    "HOUR" => s / 3600,
                    "MINUTE" => s / 60 % 60,
                    _ => s % 60,
                } as f64)
            }
            "WEEKDAY" => {
                let d = (num(0)?.floor() as i64 + if base { 1462 } else { 0 } + 6).rem_euclid(7);
                ok(match or(1, 1.0)? as i32 {
                    2 | 11 => (d + 6) % 7 + 1,
                    3 => (d + 6) % 7,
                    _ => d + 1,
                } as f64)
            }
            "WEEKNUM" | "ISOWEEKNUM" => {
                let n = num(0)?.floor();
                let (y, ..) = day(n, base);
                if f == "ISOWEEKNUM" || given(1) && num(1)? == 21.0 {
                    // The week of its Thursday.
                    let wd = (n as i64 + if base { 1462 } else { 0 } + 5).rem_euclid(7);
                    let th = n - wd as f64 + 3.0;
                    let (y, ..) = day(th, base);
                    return ok(((th - serial(y, 1, 1, base)) / 7.0).floor() + 1.0);
                }
                let first = serial(y, 1, 1, base);
                let start = if given(1) && num(1)? as i32 % 10 != 1 { 5 } else { 6 };
                let lead = (first as i64 + if base { 1462 } else { 0 } + start).rem_euclid(7) as f64;
                ok(((n - first + lead) / 7.0).floor() + 1.0)
            }
            "EDATE" | "EOMONTH" => {
                let (y, m, d) = day(num(0)?.floor(), base);
                let k = y * 12 + m as i64 - 1 + num(1)?.trunc() as i64;
                let (y, m) = (k.div_euclid(12), k.rem_euclid(12) + 1);
                let last = (serial(y, m + 1, 1, base) - serial(y, m, 1, base)) as i64;
                ok(serial(y, m, if f == "EDATE" { (d as i64).min(last) } else { last }, base))
            }
            "DAYS" => ok(num(0)?.floor() - num(1)?.floor()),
            "DATEVALUE" => parse_date(&txt(0)?, base).map(|d| Value::Num(d.floor())).ok_or(VALUE),
            "DATEDIF" => {
                let (a, b) = (num(0)?.floor(), num(1)?.floor());
                if a > b {
                    return Err(NUM);
                }
                let ((y0, m0, d0), (y1, m1, d1)) = (day(a, base), day(b, base));
                let months = (y1 - y0) * 12 + m1 as i64 - m0 as i64 - (d1 < d0) as i64;
                ok(match txt(2)?.to_ascii_uppercase().as_str() {
                    "D" => b - a,
                    "M" => months as f64,
                    "Y" => (months / 12) as f64,
                    "YM" => (months % 12) as f64,
                    "MD" => {
                        let (y, m) = (y0 * 12 + m0 as i64 - 1 + months).pipe(|k| (k.div_euclid(12), k.rem_euclid(12) + 1));
                        b - serial(y, m, d0 as i64, base)
                    }
                    _ => b - serial(y1 - (serial(y1, m0 as i64, d0 as i64, base) > b) as i64, m0 as i64, d0 as i64, base),
                })
            }
            "NETWORKDAYS" | "WORKDAY" => {
                let a = num(0)?.floor() as i64;
                let off: HashSet<i64> = all(2).iter().filter_map(|v| if let Value::Num(n) = v { Some(*n as i64) } else { None }).collect();
                let works = |d: i64| (d + if base { 1462 } else { 0 } + 5).rem_euclid(7) < 5 && !off.contains(&d);
                if f == "NETWORKDAYS" {
                    let b = num(1)?.floor() as i64;
                    let (x, y) = (a.min(b), a.max(b));
                    if y - x > 4_000_000 {
                        return Err(NUM);
                    }
                    let n = (x..=y).filter(|d| works(*d)).count() as f64;
                    return ok(if a <= b { n } else { -n });
                }
                let n = num(1)?.trunc() as i64;
                if n.abs() > 1_000_000 {
                    return Err(NUM);
                }
                let (mut d, mut left) = (a, n.abs());
                while left > 0 {
                    d += n.signum();
                    left -= works(d) as i64;
                }
                ok(d as f64)
            }
            // Looking things up.
            "VLOOKUP" | "HLOOKUP" => {
                let key = one(0);
                let k = num(2)? as usize;
                let near = !given(3) || truth(&one(3))?;
                let g = args.get(1).map(|a| self.run(a, at)).ok_or(VALUE)?;
                let Got::Area(s, r0, c0, r1, c1) = g else {
                    let m = self.rows(g);
                    let line: Vec<Value> = if f == "VLOOKUP" { m.iter().map(|r| r[0].clone()).collect() } else { m.first().cloned().unwrap_or_default() };
                    let i = find(&key, &line, if near { 1 } else { 0 }).ok_or(NA)?;
                    let (r, c) = if f == "VLOOKUP" { (i, k.wrapping_sub(1)) } else { (k.wrapping_sub(1), i) };
                    return m.get(r).and_then(|x| x.get(c)).cloned().ok_or(REF);
                };
                let (er, ec) = self.cells.extent(s);
                let line = if f == "VLOOKUP" { Got::Area(s, r0, c0, r1.min(er.max(r0)), c0) } else { Got::Area(s, r0, c0, r0, c1.min(ec.max(c0))) };
                let i = find(&key, &self.flat(line), if near { 1 } else { 0 }).ok_or(NA)? as u32;
                let k = (k as u32).checked_sub(1).ok_or(VALUE)?;
                if f == "VLOOKUP" {
                    if c0 + k > c1 { Err(REF) } else { Ok(self.value(s, r0 + i, c0 + k)) }
                } else if r0 + k > r1 {
                    Err(REF)
                } else {
                    Ok(self.value(s, r0 + k, c0 + i))
                }
            }
            "MATCH" => find(&one(0), &all(1), or(2, 1.0)? as i32).map(|i| Value::Num(i as f64 + 1.0)).ok_or(NA),
            "XMATCH" => find(&one(0), &all(1), 0).map(|i| Value::Num(i as f64 + 1.0)).ok_or(NA),
            "XLOOKUP" => match find(&one(0), &all(1), 0) {
                Some(i) => all(2).get(i).cloned().ok_or(REF),
                None if given(3) => Ok(one(3)),
                None => Err(NA),
            },
            "LOOKUP" => {
                let v = all(1);
                let i = find(&one(0), &v, 1).ok_or(NA)?;
                if given(2) { all(2).get(i).cloned().ok_or(REF) } else { Ok(v[i].clone()) }
            }
            "CELL" | "INFO" => Err(NA),
            "TYPE" => ok(match one(0) {
                Value::Text(_) => 2.0,
                Value::Bool(_) => 4.0,
                Value::Error(_) => 16.0,
                _ => 1.0,
            }),
            _ => Err(NAME),
        }
    }
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}

impl Pipe for i64 {}

/// Functions of one value that work through arrays.
fn simple(f: &str, v: Value, base: bool) -> Value {
    if let Value::Error(_) = v {
        return v;
    }
    match f {
        "LEN" => return Value::Num(text(&v).chars().count() as f64),
        "UPPER" => return Value::Text(text(&v).to_uppercase().into()),
        "LOWER" => return Value::Text(text(&v).to_lowercase().into()),
        "TRIM" => return Value::Text(text(&v).split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").into()),
        "NOT" => return truth(&v).map_or_else(|e| e, |b| Value::Bool(!b)),
        "N" => {
            return Value::Num(match v {
                Value::Num(n) => n,
                Value::Bool(b) => b as i32 as f64,
                _ => 0.0,
            })
        }
        _ => {}
    }
    let n = match number(&v) {
        Ok(n) => n,
        Err(_) if f == "VALUE" => return parse_date(&text(&v), base).map_or(VALUE, Value::Num),
        Err(e) => return e,
    };
    let r = match f {
        "ABS" => n.abs(),
        "INT" => n.floor(),
        "SQRT" => n.sqrt(),
        "EXP" => n.exp(),
        "LN" => n.ln(),
        "SIGN" => if n == 0.0 { 0.0 } else { n.signum() },
        "YEAR" => day(n.floor(), base).0 as f64,
        "MONTH" => day(n.floor(), base).1 as f64,
        "DAY" => day(n.floor(), base).2 as f64,
        _ => n,
    };
    if r.is_finite() { Value::Num(r) } else { NUM }
}

fn day(serial: f64, base1904: bool) -> (i64, u32, u32) {
    let s = serial as i64 + if base1904 { 1462 } else { 0 };
    if s == 60 && !base1904 { (1900, 2, 29) } else { numfmt::civil(s - 25_569 + (s < 60 && !base1904) as i64) }
}

/// The day number of a date; months and days may be out of their range.
fn serial(y: i64, m: i64, d: i64, base1904: bool) -> f64 {
    let y = if (0..1900).contains(&y) { y + 1900 } else { y };
    let k = y * 12 + m - 1;
    let (y, m) = (k.div_euclid(12), k.rem_euclid(12) + 1);
    // Days since 1970-01-01.
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 + d - 1;
    let s = days + 25_569;
    (if base1904 { s - 1462 } else if s < 61 { s - 1 } else { s }) as f64
}

/// Dates as `2024-05-31`, `5/31/2024` or `31.05.2024`.
fn parse_date(s: &str, base: bool) -> Option<f64> {
    let p: Vec<i64> = s.trim().split(['-', '/', '.']).map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
    let [a, b, c] = p[..] else { return None };
    let (y, m, d) = if a > 31 { (a, b, c) } else if s.contains('.') { (c, b, a) } else { (c, a, b) };
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| serial(y, m, d, base))
}

pub fn number(v: &Value) -> Result<f64, Value> {
    match v {
        Value::Num(n) => Ok(*n),
        Value::Empty => Ok(0.0),
        Value::Bool(b) => Ok(*b as i32 as f64),
        Value::Text(t) => {
            let t = t.trim();
            let (t, k) = t.strip_suffix('%').map_or((t, 1.0), |t| (t, 0.01));
            t.replace(',', "").parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v * k).ok_or(VALUE)
        }
        Value::Error(e) => Err(Value::Error(e)),
    }
}

pub fn truth(v: &Value) -> Result<bool, Value> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::Num(n) => Ok(*n != 0.0),
        Value::Empty => Ok(false),
        Value::Text(t) if t.eq_ignore_ascii_case("true") => Ok(true),
        Value::Text(t) if t.eq_ignore_ascii_case("false") => Ok(false),
        Value::Text(_) => Err(VALUE),
        Value::Error(e) => Err(Value::Error(e)),
    }
}

pub fn text(v: &Value) -> String {
    match v {
        Value::Empty => String::new(),
        Value::Num(n) => numfmt::general(*n),
        Value::Text(t) => t.to_string(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Value::Error(e) => e.to_string(),
    }
}

/// Numbers before text before logical values.
pub fn compare(a: &Value, b: &Value) -> std::cmp::Ordering {
    let rank = |v: &Value| match v {
        Value::Empty | Value::Num(_) => 0,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        Value::Error(_) => 3,
    };
    match (a, b) {
        (Value::Empty, Value::Text(t)) => "".cmp(t),
        (Value::Text(t), Value::Empty) => (**t).cmp(""),
        (Value::Text(a), Value::Text(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        _ if rank(a) == 0 && rank(b) == 0 => number(a).unwrap_or(0.0).total_cmp(&number(b).unwrap_or(0.0)),
        _ => rank(a).cmp(&rank(b)),
    }
}

fn binary(op: &str, a: Value, b: Value) -> Value {
    use std::cmp::Ordering::*;
    if let Value::Error(_) = a {
        return a;
    }
    if let Value::Error(_) = b {
        return b;
    }
    let c = || compare(&a, &b);
    match op {
        "=" => return Value::Bool(c() == Equal),
        "<>" => return Value::Bool(c() != Equal),
        "<" => return Value::Bool(c() == Less),
        ">" => return Value::Bool(c() == Greater),
        "<=" => return Value::Bool(c() != Greater),
        ">=" => return Value::Bool(c() != Less),
        "&" => return Value::Text((text(&a) + &text(&b)).into()),
        _ => {}
    }
    let (x, y) = match (number(&a), number(&b)) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let r = match op {
        "+" => x + y,
        "-" => x - y,
        "*" => x * y,
        "/" if y == 0.0 => return DIV,
        "/" => x / y,
        _ => x.powf(y),
    };
    if r.is_finite() { Value::Num(r) } else { NUM }
}

/// Position of a value: exact (0, with wildcards), the last not above it in
/// rising values (1), the last not below it in falling ones (-1).
fn find(key: &Value, v: &[Value], mode: i32) -> Option<usize> {
    use std::cmp::Ordering::*;
    if let Value::Error(_) = key {
        return None;
    }
    let same_kind = |x: &Value| std::mem::discriminant(x) == std::mem::discriminant(key) || *key == Value::Empty && matches!(x, Value::Num(_));
    if mode == 0 {
        let c = Criterion::exactly(key);
        return v.iter().position(|x| same_kind(x) && c.holds(x));
    }
    let mut best = None;
    for (i, x) in v.iter().enumerate().filter(|(_, x)| same_kind(x)) {
        match compare(x, key) {
            Equal => best = Some(i),
            Less if mode > 0 => best = Some(i),
            Greater if mode < 0 => best = Some(i),
            _ => break,
        }
    }
    best
}

/// A condition as `">5"`, `"a*"` or a value.
pub struct Criterion {
    op: &'static str,
    value: Value,
    /// Text with `*` and `?`, in lower case.
    pattern: Option<Vec<char>>,
}

impl Criterion {
    fn exactly(v: &Value) -> Criterion {
        let pattern = match v {
            Value::Text(t) if t.contains(['*', '?']) => Some(t.to_lowercase().chars().collect()),
            _ => None,
        };
        Criterion { op: "=", value: v.clone(), pattern }
    }

    pub fn new(v: &Value) -> Criterion {
        let Value::Text(t) = v else { return Criterion::exactly(if *v == Value::Empty { &Value::Num(0.0) } else { v }) };
        let op = ["<=", ">=", "<>", "=", "<", ">"].into_iter().find(|o| t.starts_with(o));
        let rest = &t[op.map_or(0, |o| o.len())..];
        let value = match number(&Value::Text(rest.into())) {
            Ok(n) if !rest.is_empty() => Value::Num(n),
            _ if rest.eq_ignore_ascii_case("true") => Value::Bool(true),
            _ if rest.eq_ignore_ascii_case("false") => Value::Bool(false),
            _ => parse_date(rest, false).map_or_else(|| Value::Text(rest.into()), Value::Num),
        };
        Criterion { op: op.unwrap_or("="), ..Criterion::exactly(&value) }
    }

    pub fn holds(&self, v: &Value) -> bool {
        use std::cmp::Ordering::*;
        let equal = || match (&self.pattern, v, &self.value) {
            (Some(p), Value::Text(t), _) => wild(p, &t.to_lowercase().chars().collect::<Vec<_>>()),
            (Some(_), ..) => false,
            (_, Value::Empty, Value::Text(t)) => t.is_empty(),
            (_, Value::Empty, _) => false,
            (_, Value::Text(t), Value::Num(n)) => number(&Value::Text(t.clone())) == Ok(*n),
            _ => compare(v, &self.value) == Equal,
        };
        match self.op {
            "=" => equal(),
            "<>" => !equal(),
            o => {
                // Only values of the same kind are in an order.
                if std::mem::discriminant(v) != std::mem::discriminant(&self.value) {
                    return false;
                }
                let c = compare(v, &self.value);
                match o {
                    "<" => c == Less,
                    ">" => c == Greater,
                    "<=" => c != Greater,
                    _ => c != Less,
                }
            }
        }
    }
}

fn wild(p: &[char], t: &[char]) -> bool {
    let (mut i, mut k) = (0, 0);
    let mut back: Option<(usize, usize)> = None;
    while k < t.len() {
        match p.get(i) {
            Some('*') => {
                back = Some((i, k));
                i += 1;
            }
            Some('~') if p.get(i + 1) == Some(&t[k]) => {
                i += 2;
                k += 1;
            }
            Some(c) if *c == '?' || *c == t[k] => {
                i += 1;
                k += 1;
            }
            _ => match &mut back {
                Some((s, m)) => {
                    *m += 1;
                    (i, k) = (*s + 1, *m);
                }
                None => return false,
            },
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sheet(Vec<Vec<(Value, Option<&'static str>)>>);

    impl Cells for Sheet {
        fn sheet(&self, n: &str) -> Option<usize> {
            (n == "Data 1").then_some(0)
        }
        fn cell(&self, _: usize, r: u32, c: u32) -> Content<'_> {
            match self.0.get(r as usize).and_then(|x| x.get(c as usize)) {
                Some((_, Some(f))) => Content::Formula(f, 0, 0),
                Some((v, None)) => Content::Value(v.clone()),
                None => Content::Value(Value::Empty),
            }
        }
        fn extent(&self, _: usize) -> (u32, u32) {
            (self.0.len() as u32, 4)
        }
        fn name(&self, n: &str) -> Option<&str> {
            (n == "Rate").then_some("'Data 1'!$B$2")
        }
        fn base1904(&self) -> bool {
            false
        }
    }

    fn eval(f: &str) -> String {
        let t = |s: &str| (Value::Text(s.into()), None);
        let n = |v: f64| (Value::Num(v), None);
        let s = Sheet(vec![
            vec![t("name"), t("price"), t("count"), t("sum")],
            vec![t("apple"), n(2.5), n(4.0), (Value::Empty, Some("B2*C2"))],
            vec![t("pear"), n(3.0), n(10.0), (Value::Empty, Some("B3*C3"))],
            vec![t("plum"), n(1.0), n(7.0), (Value::Empty, Some("B4*C4"))],
            vec![t("total"), (Value::Empty, None), (Value::Empty, Some("SUM(C2:C4)")), (Value::Empty, Some("SUM(D2:D4)+D5*0"))],
        ]);
        text(&Calc::new(&s).eval(f, 0, 9, 9, 0, 0))
    }

    #[test]
    fn arithmetic_and_references() {
        for (f, v) in [
            ("=1+2*3^2", "19"),
            ("-2^2", "4"),
            ("(1+2)*3%", "0.09"),
            ("D5", "47"),
            ("SUM(A:D)", "142.5"),
            ("SUM(2:2)", "16.5"),
            ("'Data 1'!C5&\" items\"", "21 items"),
            ("Rate*2", "5"),
            ("1/0", "#DIV/0!"),
            ("IFERROR(1/0,\"-\")", "-"),
            ("A2=\"APPLE\"", "TRUE"),
            ("nope(1)", "#NAME?"),
            ("SUM({1,2;3,4})", "10"),
            ("\"say \"\"hi\"\"\"", "say \"hi\""),
        ] {
            assert_eq!(eval(f), v, "{f}");
        }
    }

    #[test]
    fn functions() {
        for (f, v) in [
            ("IF(B2>2,\"dear\",\"cheap\")", "dear"),
            ("AVERAGE(B2:B4)", "2.166666667"),
            ("COUNTIF(A2:A4,\"p*\")", "2"),
            ("SUMIF(B2:B4,\">=2.5\",C2:C4)", "14"),
            ("SUMIFS(C2:C4,A2:A4,\"<>pear\",B2:B4,\">1\")", "4"),
            ("VLOOKUP(\"pear\",A2:D4,4,FALSE)", "30"),
            ("INDEX(A2:A4,MATCH(10,C2:C4,0))", "pear"),
            ("XLOOKUP(\"fig\",A2:A4,B2:B4,\"none\")", "none"),
            ("SUMPRODUCT(B2:B4,C2:C4)", "47"),
            ("SUMPRODUCT((B2:B4>2)*C2:C4)", "14"),
            ("ROUND(2.345,2)", "2.35"),
            ("ROUNDDOWN(-2.7,0)", "-2"),
            ("MOD(-3,5)", "2"),
            ("TEXT(1234.5,\"#,##0.00\")", "1,234.50"),
            ("LEFT(\"hello\",2)&MID(\"hello\",3,2)&RIGHT(\"hello\")", "hello"),
            ("PROPER(\"two words\")", "Two Words"),
            ("SUBSTITUTE(\"a-b-c\",\"-\",\"+\",2)", "a-b+c"),
            ("TEXT(DATE(2024,2,30),\"yyyy-mm-dd\")", "2024-03-01"),
            ("TEXT(EOMONTH(DATE(2024,1,31),1),\"d mmm\")", "29 Feb"),
            ("WEEKDAY(DATE(2026,12,15))", "3"),
            ("NETWORKDAYS(DATE(2026,12,14),DATE(2026,12,20))", "5"),
            ("DATEDIF(DATE(2020,5,20),DATE(2026,12,15),\"Y\")", "6"),
            ("ROUND(PMT(0.01,12,1000),2)", "-88.85"),
            ("MEDIAN(1,3,2,10)", "2.5"),
            ("TEXTJOIN(\", \",TRUE,A2:A4)", "apple, pear, plum"),
            ("CHOOSE(2,\"a\",\"b\")", "b"),
            ("OFFSET(A1,2,1)", "3"),
            ("COUNTA(A1:D1)", "4"),
            ("LARGE(C2:C4,2)", "7"),
        ] {
            assert_eq!(eval(f), v, "{f}");
        }
    }

    #[test]
    fn nonsense_is_refused() {
        for f in ["", "=", "1+", "SUM(", "A1:", "((((", "\"open", "{1,2", "'x", "#", "A1 B1", "SUM(1,,2)+", "$", "1e999"] {
            let _ = eval(f);
        }
        assert_eq!(eval(&"(".repeat(5000)), "#NAME?");
        // A cell that depends on itself.
        let s = Sheet(vec![vec![(Value::Empty, Some("A1+1"))]]);
        assert_eq!(Calc::new(&s).value(0, 0, 0), Value::Num(1.0));
    }
}
