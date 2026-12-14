//! Lowering for resumable (generator / async) function bodies: every
//! `yield` / `await` is moved into one of two statement forms the
//! coroutine executor can suspend at —
//!
//! - `let t = yield x;` / `let t = await x;` (a temporary), or
//! - `yield x;` / `await x;` (an expression statement),
//!
//! with operands free of further suspensions. Expressions are split into
//! temporaries in evaluation order; `&&`, `||`, `??` and `?:` become `if`
//! statements so short-circuiting is kept; loop conditions and updates
//! with suspensions are moved into the loop body; `switch` case tests are
//! evaluated one by one.

use super::ast::*;
use std::cell::Cell;
use std::rc::Rc;

thread_local! {
    static COUNTER: Cell<u64> = const { Cell::new(0) };
}

fn temp() -> Rc<str> {
    let n = COUNTER.with(|c| {
        let v = c.get();
        c.set(v + 1);
        v
    });
    Rc::from(format!("\u{0}t{n}").as_str())
}

pub fn expr_suspends(e: &Expr) -> bool {
    match e {
        Expr::Yield(..) | Expr::Await(_) => true,
        Expr::Func(_) | Expr::Class(_) => false,
        Expr::Num(_) | Expr::BigInt(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null | Expr::Undef | Expr::Regex(..) | Expr::Ident(_) | Expr::This | Expr::NewTarget => false,
        Expr::Template(_, es) | Expr::Array(es) | Expr::Seq(es) | Expr::SuperCall(es) => es.iter().any(expr_suspends),
        Expr::Tagged(t, _, _, es) => expr_suspends(t) || es.iter().any(expr_suspends),
        Expr::Object(ps) => ps.iter().any(|p| match p {
            Prop::Value(k, v) => key_suspends(k) || expr_suspends(v),
            Prop::Getter(k, _) | Prop::Setter(k, _) => key_suspends(k),
            Prop::Spread(e) => expr_suspends(e),
        }),
        Expr::Spread(a) | Expr::Unary(_, a) | Expr::Update(_, _, a) | Expr::Chain(a) | Expr::SuperMember(a) => expr_suspends(a),
        Expr::Binary(_, a, b) | Expr::Assign(_, a, b) | Expr::Member(a, b, _) => expr_suspends(a) || expr_suspends(b),
        Expr::AssignPattern(p, v) => pattern_suspends(p) || expr_suspends(v),
        Expr::Cond(a, b, c) => expr_suspends(a) || expr_suspends(b) || expr_suspends(c),
        Expr::Call(f, args, _) | Expr::New(f, args) => expr_suspends(f) || args.iter().any(expr_suspends),
        Expr::CallThis(f, t, args) => expr_suspends(f) || expr_suspends(t) || args.iter().any(expr_suspends),
    }
}

fn key_suspends(k: &PropKey) -> bool {
    matches!(k, PropKey::Computed(e) if expr_suspends(e))
}

fn pattern_suspends(p: &Pattern) -> bool {
    match p {
        Pattern::Ident(_) => false,
        Pattern::Target(e) => expr_suspends(e),
        Pattern::Array(els, rest) => els.iter().flatten().any(|(p, d)| pattern_suspends(p) || d.as_ref().map(expr_suspends).unwrap_or(false)) || rest.as_ref().map(|r| pattern_suspends(r)).unwrap_or(false),
        Pattern::Object(ps, rest) => ps.iter().any(|(k, p, d)| key_suspends(k) || pattern_suspends(p) || d.as_ref().map(expr_suspends).unwrap_or(false)) || rest.as_ref().map(|r| pattern_suspends(r)).unwrap_or(false),
    }
}

pub fn stmt_suspends(s: &Stmt) -> bool {
    match s {
        Stmt::Var(_, ds) => ds.iter().any(|(p, i)| pattern_suspends(p) || i.as_ref().map(expr_suspends).unwrap_or(false)),
        Stmt::Func(_) | Stmt::Class(_) | Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) => false,
        Stmt::Expr(e) | Stmt::Throw(e) => expr_suspends(e),
        Stmt::Return(e) => e.as_ref().map(expr_suspends).unwrap_or(false),
        Stmt::If(c, a, b) => expr_suspends(c) || stmt_suspends(a) || b.as_ref().map(|b| stmt_suspends(b)).unwrap_or(false),
        Stmt::For(i, t, u, b) => i.as_ref().map(|s| stmt_suspends(s)).unwrap_or(false) || t.as_ref().map(expr_suspends).unwrap_or(false) || u.as_ref().map(expr_suspends).unwrap_or(false) || stmt_suspends(b),
        Stmt::ForIn(h, o, b) | Stmt::ForOf(h, o, b) => {
            let hp = match h {
                ForHead::Decl(_, p) | ForHead::Target(p) => pattern_suspends(p),
            };
            hp || expr_suspends(o) || stmt_suspends(b)
        }
        Stmt::While(c, b) => expr_suspends(c) || stmt_suspends(b),
        Stmt::DoWhile(b, c) => expr_suspends(c) || stmt_suspends(b),
        Stmt::Try(b, c, f) => b.iter().any(stmt_suspends) || c.as_ref().map(|(_, cb)| cb.iter().any(stmt_suspends)).unwrap_or(false) || f.as_ref().map(|fb| fb.iter().any(stmt_suspends)).unwrap_or(false),
        Stmt::Switch(d, cases) => expr_suspends(d) || cases.iter().any(|(t, b)| t.as_ref().map(expr_suspends).unwrap_or(false) || b.iter().any(stmt_suspends)),
        Stmt::Block(b) => b.iter().any(stmt_suspends),
        Stmt::Labeled(_, s) => stmt_suspends(s),
    }
}

fn let_(name: &Rc<str>, e: Expr) -> Stmt {
    Stmt::Var(VarKind::Let, vec![(Pattern::Ident(name.clone()), Some(e))])
}

fn set(name: &Rc<str>, e: Expr) -> Stmt {
    Stmt::Expr(Expr::Assign("=", Box::new(Expr::Ident(name.clone())), Box::new(e)))
}

fn is_constant(e: &Expr) -> bool {
    matches!(e, Expr::Num(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null | Expr::Undef)
}

/// Evaluates `e` into a value usable after later suspensions: constants
/// stay, anything else goes into a temporary.
fn capture(e: Expr, pre: &mut Vec<Stmt>) -> Expr {
    let (p, v) = lift(e);
    pre.extend(p);
    if is_constant(&v) || matches!(v, Expr::Func(_)) {
        v
    } else {
        let t = temp();
        pre.push(let_(&t, v));
        Expr::Ident(t)
    }
}

/// Lifts the operands of a list in order: those before the last one that
/// suspends are captured into temporaries.
fn lift_list(items: Vec<Expr>, pre: &mut Vec<Stmt>) -> Vec<Expr> {
    let last = items.iter().rposition(expr_suspends);
    let Some(last) = last else { return items };
    items
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            if i < last {
                match e {
                    Expr::Spread(inner) => Expr::Spread(Box::new(capture(*inner, pre))),
                    e => capture(e, pre),
                }
            } else if i == last {
                match e {
                    Expr::Spread(inner) => {
                        let (p, v) = lift(*inner);
                        pre.extend(p);
                        Expr::Spread(Box::new(v))
                    }
                    e => {
                        let (p, v) = lift(e);
                        pre.extend(p);
                        v
                    }
                }
            } else {
                e
            }
        })
        .collect()
}

/// Splits `e` into statements to run first and a suspension-free result.
pub fn lift(e: Expr) -> (Vec<Stmt>, Expr) {
    if !expr_suspends(&e) {
        return (Vec::new(), e);
    }
    let mut pre = Vec::new();
    let v = match e {
        Expr::Yield(arg, delegate) => {
            let a = arg.map(|a| Box::new(capture_value(*a, &mut pre)));
            let t = temp();
            pre.push(let_(&t, Expr::Yield(a, delegate)));
            Expr::Ident(t)
        }
        Expr::Await(arg) => {
            let a = capture_value(*arg, &mut pre);
            let t = temp();
            pre.push(let_(&t, Expr::Await(Box::new(a))));
            Expr::Ident(t)
        }
        Expr::Binary(op @ ("&&" | "||" | "??"), a, b) => {
            let t = temp();
            let (pa, va) = lift(*a);
            pre.extend(pa);
            pre.push(let_(&t, va));
            let (pb, vb) = lift(*b);
            let mut then = pb;
            then.push(set(&t, vb));
            let id = Expr::Ident(t.clone());
            let cond = match op {
                "&&" => id,
                "||" => Expr::Unary("!", Box::new(id)),
                _ => Expr::Binary("==", Box::new(id), Box::new(Expr::Null)),
            };
            pre.push(Stmt::If(cond, Rc::new(Stmt::Block(Rc::new(then))), None));
            Expr::Ident(t)
        }
        Expr::Cond(c, a, b) => {
            let t = temp();
            let (pc, vc) = lift(*c);
            pre.extend(pc);
            pre.push(Stmt::Var(VarKind::Let, vec![(Pattern::Ident(t.clone()), None)]));
            let (pa, va) = lift(*a);
            let (pb, vb) = lift(*b);
            let mut ta = pa;
            ta.push(set(&t, va));
            let mut tb = pb;
            tb.push(set(&t, vb));
            pre.push(Stmt::If(vc, Rc::new(Stmt::Block(Rc::new(ta))), Some(Rc::new(Stmt::Block(Rc::new(tb))))));
            Expr::Ident(t)
        }
        Expr::Assign(op @ ("&&=" | "||=" | "??="), target, value) => {
            let base = &op[..op.len() - 1];
            let b: &'static str = match base {
                "&&" => "&&",
                "||" => "||",
                _ => "??",
            };
            let (p, v) = lift(Expr::Binary(b, target.clone(), Box::new(Expr::Assign("=", target, value))));
            pre.extend(p);
            v
        }
        Expr::Assign(op, target, value) => {
            let target = match *target {
                Expr::Member(o, k, opt) => {
                    let o = capture(*o, &mut pre);
                    let k = capture(*k, &mut pre);
                    Expr::Member(Box::new(o), Box::new(k), opt)
                }
                t => t,
            };
            let (p, v) = lift(*value);
            pre.extend(p);
            Expr::Assign(op, Box::new(target), Box::new(v))
        }
        Expr::AssignPattern(p, value) => {
            let (pv, v) = lift(*value);
            pre.extend(pv);
            Expr::AssignPattern(p, Box::new(v))
        }
        Expr::Call(f, args, opt) => {
            let any_arg = args.iter().any(expr_suspends);
            match *f {
                Expr::Member(o, k, mopt) if any_arg || expr_suspends(&o) || expr_suspends(&k) => {
                    let o = capture(*o, &mut pre);
                    let k = capture(*k, &mut pre);
                    let fv = capture(Expr::Member(Box::new(o.clone()), Box::new(k), mopt), &mut pre);
                    let args = lift_list(args, &mut pre);
                    Expr::CallThis(Box::new(fv), Box::new(o), args)
                }
                f => {
                    let f = if any_arg { capture(f, &mut pre) } else {
                        let (p, v) = lift(f);
                        pre.extend(p);
                        v
                    };
                    let args = lift_list(args, &mut pre);
                    Expr::Call(Box::new(f), args, opt)
                }
            }
        }
        Expr::CallThis(f, t, args) => {
            let mut all = vec![*f, *t];
            all.extend(args);
            let mut v = lift_list(all, &mut pre);
            let args = v.split_off(2);
            let t = v.pop().unwrap();
            let f = v.pop().unwrap();
            Expr::CallThis(Box::new(f), Box::new(t), args)
        }
        Expr::New(f, args) => {
            let mut all = vec![*f];
            all.extend(args);
            let mut v = lift_list(all, &mut pre);
            let args = v.split_off(1);
            Expr::New(Box::new(v.pop().unwrap()), args)
        }
        Expr::SuperCall(args) => Expr::SuperCall(lift_list(args, &mut pre)),
        Expr::Member(o, k, opt) => {
            let v = lift_list(vec![*o, *k], &mut pre);
            let mut it = v.into_iter();
            Expr::Member(Box::new(it.next().unwrap()), Box::new(it.next().unwrap()), opt)
        }
        Expr::Chain(inner) => {
            let (p, v) = lift(*inner);
            pre.extend(p);
            Expr::Chain(Box::new(v))
        }
        Expr::SuperMember(k) => {
            let (p, v) = lift(*k);
            pre.extend(p);
            Expr::SuperMember(Box::new(v))
        }
        Expr::Binary(op, a, b) => {
            let v = lift_list(vec![*a, *b], &mut pre);
            let mut it = v.into_iter();
            Expr::Binary(op, Box::new(it.next().unwrap()), Box::new(it.next().unwrap()))
        }
        Expr::Unary(op, a) => {
            let (p, v) = lift(*a);
            pre.extend(p);
            Expr::Unary(op, Box::new(v))
        }
        Expr::Update(op, prefix, a) => {
            let a = match *a {
                Expr::Member(o, k, opt) => {
                    let o = capture(*o, &mut pre);
                    let k = capture(*k, &mut pre);
                    Expr::Member(Box::new(o), Box::new(k), opt)
                }
                other => {
                    let (p, v) = lift(other);
                    pre.extend(p);
                    v
                }
            };
            Expr::Update(op, prefix, Box::new(a))
        }
        Expr::Spread(a) => {
            let (p, v) = lift(*a);
            pre.extend(p);
            Expr::Spread(Box::new(v))
        }
        Expr::Array(items) => Expr::Array(lift_list(items, &mut pre)),
        Expr::Template(strs, es) => Expr::Template(strs, lift_list(es, &mut pre)),
        Expr::Tagged(tag, c, r, es) => {
            let mut all = vec![*tag];
            all.extend(es);
            let mut v = lift_list(all, &mut pre);
            let es = v.split_off(1);
            Expr::Tagged(Box::new(v.pop().unwrap()), c, r, es)
        }
        Expr::Seq(items) => {
            let n = items.len();
            let mut last = Expr::Undef;
            for (i, it) in items.into_iter().enumerate() {
                let (p, v) = lift(it);
                pre.extend(p);
                if i + 1 == n {
                    last = v;
                } else {
                    pre.push(Stmt::Expr(v));
                }
            }
            last
        }
        Expr::Object(props) => {
            // Keys and values in order; everything before the last suspension is captured.
            let mut flat = Vec::new();
            for p in &props {
                match p {
                    Prop::Value(k, v) => {
                        flat.push(match k {
                            PropKey::Computed(e) => Some((**e).clone()),
                            _ => None,
                        });
                        flat.push(Some(v.clone()));
                    }
                    Prop::Getter(k, _) | Prop::Setter(k, _) => flat.push(match k {
                        PropKey::Computed(e) => Some((**e).clone()),
                        _ => None,
                    }),
                    Prop::Spread(e) => flat.push(Some(e.clone())),
                }
            }
            let exprs: Vec<Expr> = flat.iter().map(|x| x.clone().unwrap_or(Expr::Undef)).collect();
            let mut lifted = lift_list(exprs, &mut pre).into_iter();
            let mut out = Vec::new();
            for p in props {
                match p {
                    Prop::Value(k, _) => {
                        let k = match k {
                            PropKey::Computed(_) => PropKey::Computed(Box::new(lifted.next().unwrap())),
                            k => {
                                lifted.next();
                                k
                            }
                        };
                        out.push(Prop::Value(k, lifted.next().unwrap()));
                    }
                    Prop::Getter(k, f) => {
                        let v = lifted.next().unwrap();
                        out.push(Prop::Getter(if let PropKey::Computed(_) = k { PropKey::Computed(Box::new(v)) } else { k }, f));
                    }
                    Prop::Setter(k, f) => {
                        let v = lifted.next().unwrap();
                        out.push(Prop::Setter(if let PropKey::Computed(_) = k { PropKey::Computed(Box::new(v)) } else { k }, f));
                    }
                    Prop::Spread(_) => out.push(Prop::Spread(lifted.next().unwrap())),
                }
            }
            Expr::Object(out)
        }
        other => other,
    };
    (pre, v)
}

/// Like `lift`, keeping a direct suspension operand in place.
fn capture_value(e: Expr, pre: &mut Vec<Stmt>) -> Expr {
    let (p, v) = lift(e);
    pre.extend(p);
    v
}

/// Lowers a function body.
pub fn lower_body(body: Vec<Stmt>) -> Vec<Stmt> {
    let mut out = Vec::new();
    for s in body {
        lower_stmt(s, &mut out);
    }
    out
}

fn lower_rc(s: &Rc<Stmt>) -> Rc<Stmt> {
    let mut v = Vec::new();
    lower_stmt((**s).clone(), &mut v);
    if v.len() == 1 {
        Rc::new(v.pop().unwrap())
    } else {
        Rc::new(Stmt::Block(Rc::new(v)))
    }
}

fn lower_list(l: &Rc<Vec<Stmt>>) -> Rc<Vec<Stmt>> {
    Rc::new(lower_body((**l).clone()))
}

fn is_prim(e: &Expr) -> bool {
    match e {
        Expr::Yield(a, _) => a.as_ref().map(|a| !expr_suspends(a)).unwrap_or(true),
        Expr::Await(a) => !expr_suspends(a),
        _ => false,
    }
}

fn lower_stmt(s: Stmt, out: &mut Vec<Stmt>) {
    if !stmt_suspends(&s) {
        out.push(s);
        return;
    }
    match s {
        Stmt::Expr(e) if is_prim(&e) => out.push(Stmt::Expr(e)),
        Stmt::Expr(e) => {
            let (p, v) = lift(e);
            out.extend(p);
            out.push(Stmt::Expr(v));
        }
        Stmt::Var(kind, decls) => {
            for (pat, init) in decls {
                match (pat, init) {
                    (Pattern::Ident(n), Some(e)) if kind == VarKind::Let && is_prim(&e) => out.push(Stmt::Var(kind, vec![(Pattern::Ident(n), Some(e))])),
                    (pat, Some(e)) => {
                        let (p, v) = lift(e);
                        out.extend(p);
                        out.push(Stmt::Var(kind, vec![(pat, Some(v))]));
                    }
                    (pat, None) => out.push(Stmt::Var(kind, vec![(pat, None)])),
                }
            }
        }
        Stmt::Return(Some(e)) => {
            let (p, v) = lift(e);
            out.extend(p);
            out.push(Stmt::Return(Some(v)));
        }
        Stmt::Throw(e) => {
            let (p, v) = lift(e);
            out.extend(p);
            out.push(Stmt::Throw(v));
        }
        Stmt::If(c, a, b) => {
            let (p, v) = lift(c);
            out.extend(p);
            out.push(Stmt::If(v, lower_rc(&a), b.as_ref().map(lower_rc)));
        }
        Stmt::Block(b) => out.push(Stmt::Block(lower_list(&b))),
        Stmt::Labeled(l, s) => out.push(Stmt::Labeled(l, lower_rc(&s))),
        Stmt::Try(b, c, f) => out.push(Stmt::Try(lower_list(&b), c.map(|(p, cb)| (p, lower_list(&cb))), f.as_ref().map(lower_list))),
        Stmt::While(c, body) => {
            if !expr_suspends(&c) {
                out.push(Stmt::While(c, lower_rc(&body)));
                return;
            }
            // while (true) { pre; if (!c) break; body }
            let (p, v) = lift(c);
            let mut inner = p;
            inner.push(Stmt::If(Expr::Unary("!", Box::new(v)), Rc::new(Stmt::Break(None)), None));
            lower_stmt((*body).clone(), &mut inner);
            out.push(Stmt::While(Expr::Bool(true), Rc::new(Stmt::Block(Rc::new(inner)))));
        }
        Stmt::DoWhile(body, c) => {
            if !expr_suspends(&c) {
                out.push(Stmt::DoWhile(lower_rc(&body), c));
                return;
            }
            // let first = true; while (true) { if (!first) { pre; if (!c) break; } first = false; body }
            let first = temp();
            out.push(let_(&first, Expr::Bool(true)));
            let (p, v) = lift(c);
            let mut check = p;
            check.push(Stmt::If(Expr::Unary("!", Box::new(v)), Rc::new(Stmt::Break(None)), None));
            let mut inner = vec![Stmt::If(Expr::Unary("!", Box::new(Expr::Ident(first.clone()))), Rc::new(Stmt::Block(Rc::new(check))), None), set(&first, Expr::Bool(false))];
            lower_stmt((*body).clone(), &mut inner);
            out.push(Stmt::While(Expr::Bool(true), Rc::new(Stmt::Block(Rc::new(inner)))));
        }
        Stmt::For(init, test, update, body) => {
            let head_suspends = init.as_ref().map(|s| stmt_suspends(s)).unwrap_or(false) || test.as_ref().map(expr_suspends).unwrap_or(false) || update.as_ref().map(expr_suspends).unwrap_or(false);
            if !head_suspends {
                out.push(Stmt::For(init, test, update, lower_rc(&body)));
                return;
            }
            // { init; let first = true; while (true) { if (!first) update; first = false; if (!test) break; body } }
            let mut block = Vec::new();
            if let Some(i) = init {
                lower_stmt((*i).clone(), &mut block);
            }
            let first = temp();
            block.push(let_(&first, Expr::Bool(true)));
            let mut inner = Vec::new();
            if let Some(u) = update {
                let mut us = Vec::new();
                lower_stmt(Stmt::Expr(u), &mut us);
                inner.push(Stmt::If(Expr::Unary("!", Box::new(Expr::Ident(first.clone()))), Rc::new(Stmt::Block(Rc::new(us))), None));
            }
            inner.push(set(&first, Expr::Bool(false)));
            if let Some(t) = test {
                let (p, v) = lift(t);
                inner.extend(p);
                inner.push(Stmt::If(Expr::Unary("!", Box::new(v)), Rc::new(Stmt::Break(None)), None));
            }
            lower_stmt((*body).clone(), &mut inner);
            block.push(Stmt::While(Expr::Bool(true), Rc::new(Stmt::Block(Rc::new(inner)))));
            out.push(Stmt::Block(Rc::new(block)));
        }
        Stmt::ForOf(head, obj, body) => {
            let (p, v) = lift(obj);
            out.extend(p);
            out.push(Stmt::ForOf(head, v, lower_rc(&body)));
        }
        Stmt::ForIn(head, obj, body) => {
            let (p, v) = lift(obj);
            out.extend(p);
            out.push(Stmt::ForIn(head, v, lower_rc(&body)));
        }
        Stmt::Switch(d, cases) => {
            let tests_suspend = cases.iter().any(|(t, _)| t.as_ref().map(expr_suspends).unwrap_or(false));
            let (p, v) = lift(d);
            out.extend(p);
            if !tests_suspend {
                let cases: Vec<(Option<Expr>, Vec<Stmt>)> = cases.iter().map(|(t, b)| (t.clone(), lower_body(b.clone()))).collect();
                out.push(Stmt::Switch(v, Rc::new(cases)));
                return;
            }
            // Evaluate the tests one by one, then switch on the matching index.
            let disc = temp();
            let idx = temp();
            out.push(let_(&disc, v));
            out.push(let_(&idx, Expr::Num(-1.0)));
            let mut chain: Vec<Stmt> = Vec::new();
            for (i, (t, _)) in cases.iter().enumerate().rev() {
                let Some(t) = t else { continue };
                let (pt, vt) = lift(t.clone());
                let mut block = pt;
                let hit = Stmt::Expr(Expr::Assign("=", Box::new(Expr::Ident(idx.clone())), Box::new(Expr::Num(i as f64))));
                let rest = std::mem::take(&mut chain);
                block.push(Stmt::If(
                    Expr::Binary("===", Box::new(Expr::Ident(disc.clone())), Box::new(vt)),
                    Rc::new(hit),
                    if rest.is_empty() { None } else { Some(Rc::new(Stmt::Block(Rc::new(rest)))) },
                ));
                chain = block;
            }
            out.extend(chain);
            let new_cases: Vec<(Option<Expr>, Vec<Stmt>)> = cases.iter().enumerate().map(|(i, (t, b))| (t.as_ref().map(|_| Expr::Num(i as f64)), lower_body(b.clone()))).collect();
            out.push(Stmt::Switch(Expr::Ident(idx), Rc::new(new_cases)));
        }
        other => out.push(other),
    }
}
