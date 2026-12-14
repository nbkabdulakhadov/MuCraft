//! PDF functions (ISO 32000-1 §7.10): sampled, exponential, stitching and
//! PostScript calculator functions.

use crate::pdf::document::Document;
use crate::pdf::lexer::{Lexer, Token};
use crate::pdf::object::{Dict, Object};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Function {
    Sampled {
        domain: Vec<(f32, f32)>,
        range: Vec<(f32, f32)>,
        size: Vec<usize>,
        encode: Vec<(f32, f32)>,
        decode: Vec<(f32, f32)>,
        /// Samples normalised to 0..1, `outputs` values per sample point.
        samples: Vec<f32>,
        outputs: usize,
    },
    Exponential {
        domain: (f32, f32),
        c0: Vec<f32>,
        c1: Vec<f32>,
        n: f32,
        range: Option<Vec<(f32, f32)>>,
    },
    Stitching {
        domain: (f32, f32),
        funcs: Vec<Arc<Function>>,
        bounds: Vec<f32>,
        encode: Vec<(f32, f32)>,
        outputs: usize,
    },
    PostScript {
        domain: Vec<(f32, f32)>,
        range: Vec<(f32, f32)>,
        code: Arc<Vec<PsOp>>,
    },
    /// Array of single-output functions (allowed for shadings).
    Array(Vec<Arc<Function>>),
}

fn pairs(o: &Object, doc: &Document) -> Vec<(f32, f32)> {
    let o = doc.resolve(o);
    let Some(a) = o.as_array() else { return vec![] };
    a.chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| (doc.resolve(&c[0]).as_f32().unwrap_or(0.0), doc.resolve(&c[1]).as_f32().unwrap_or(1.0)))
        .collect()
}

fn floats(o: Option<&Object>, doc: &Document) -> Option<Vec<f32>> {
    let o = doc.resolve(o?);
    let a = o.as_array()?;
    Some(a.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect())
}

impl Function {
    /// Number of output values.
    pub fn outputs(&self) -> usize {
        match self {
            Function::Sampled { outputs, .. } => *outputs,
            Function::Exponential { c0, .. } => c0.len(),
            Function::Stitching { outputs, .. } => *outputs,
            Function::PostScript { range, .. } => range.len(),
            Function::Array(v) => v.len(),
        }
    }

    pub fn load(doc: &Document, o: &Object) -> Option<Arc<Function>> {
        Self::load_depth(doc, o, 0)
    }

    fn load_depth(doc: &Document, o: &Object, depth: u32) -> Option<Arc<Function>> {
        if depth > 8 {
            return None;
        }
        let r = doc.resolve(o);
        if let Some(a) = r.as_array() {
            let fs: Vec<Arc<Function>> = a.iter().filter_map(|f| Self::load_depth(doc, f, depth + 1)).collect();
            if fs.is_empty() {
                return None;
            }
            return Some(Arc::new(Function::Array(fs)));
        }
        let d: &Dict = r.as_dict()?;
        let ftype = doc.dict_get_int(d, b"FunctionType")?;
        let domain = pairs(d.get(b"Domain").unwrap_or(&Object::Null), doc);
        let range = pairs(d.get(b"Range").unwrap_or(&Object::Null), doc);
        let f = match ftype {
            0 => {
                let s = r.as_stream()?;
                let size: Vec<usize> = floats(d.get(b"Size"), doc)?.iter().map(|v| (*v as usize).clamp(1, 1 << 16)).collect();
                if domain.is_empty() || range.is_empty() || size.len() != domain.len() {
                    return None;
                }
                let bps = doc.dict_get_int(d, b"BitsPerSample").unwrap_or(8) as u32;
                if !matches!(bps, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
                    return None;
                }
                let encode = {
                    let e = pairs(d.get(b"Encode").unwrap_or(&Object::Null), doc);
                    if e.len() == size.len() {
                        e
                    } else {
                        size.iter().map(|&s| (0.0, (s - 1) as f32)).collect()
                    }
                };
                let decode = {
                    let e = pairs(d.get(b"Decode").unwrap_or(&Object::Null), doc);
                    if e.len() == range.len() {
                        e
                    } else {
                        range.clone()
                    }
                };
                let outputs = range.len();
                let total: usize = size.iter().product::<usize>().checked_mul(outputs)?;
                if total > 1 << 24 {
                    return None;
                }
                let data = doc.decode_stream(s).ok()?;
                let maxv = if bps >= 32 { u32::MAX as f64 } else { ((1u64 << bps) - 1) as f64 };
                let mut samples = Vec::with_capacity(total);
                let mut bitpos = 0usize;
                for _ in 0..total {
                    let mut v: u64 = 0;
                    for _ in 0..bps {
                        let byte = data.get(bitpos >> 3).copied().unwrap_or(0);
                        let bit = (byte >> (7 - (bitpos & 7))) & 1;
                        v = (v << 1) | bit as u64;
                        bitpos += 1;
                    }
                    samples.push((v as f64 / maxv) as f32);
                }
                Function::Sampled { domain, range, size, encode, decode, samples, outputs }
            }
            2 => {
                let c0 = floats(d.get(b"C0"), doc).unwrap_or_else(|| vec![0.0]);
                let c1 = floats(d.get(b"C1"), doc).unwrap_or_else(|| vec![1.0]);
                if c0.len() != c1.len() {
                    return None;
                }
                let n = doc.dict_get_f32(d, b"N").unwrap_or(1.0);
                Function::Exponential {
                    domain: domain.first().copied().unwrap_or((0.0, 1.0)),
                    c0,
                    c1,
                    n,
                    range: if range.is_empty() { None } else { Some(range) },
                }
            }
            3 => {
                let fo = doc.dict_get(d, b"Functions");
                let fa = fo.as_array()?;
                let funcs: Vec<Arc<Function>> = fa.iter().filter_map(|f| Self::load_depth(doc, f, depth + 1)).collect();
                if funcs.is_empty() || funcs.len() != fa.len() {
                    return None;
                }
                let bounds = floats(d.get(b"Bounds"), doc).unwrap_or_default();
                let encode = pairs(d.get(b"Encode").unwrap_or(&Object::Null), doc);
                let outputs = funcs[0].outputs();
                Function::Stitching { domain: domain.first().copied().unwrap_or((0.0, 1.0)), funcs, bounds, encode, outputs }
            }
            4 => {
                let s = r.as_stream()?;
                let data = doc.decode_stream(s).ok()?;
                let code = parse_ps(&data)?;
                if range.is_empty() {
                    return None;
                }
                Function::PostScript { domain, range, code: Arc::new(code) }
            }
            _ => return None,
        };
        Some(Arc::new(f))
    }

    /// Evaluates; `out` must have room for `outputs()` values.
    pub fn eval(&self, input: &[f32], out: &mut [f32]) {
        match self {
            Function::Sampled { domain, range, size, encode, decode, samples, outputs } => {
                let m = domain.len();
                let n = *outputs;
                // Compute encoded positions.
                let mut e = [0f32; 8];
                let m = m.min(8);
                for i in 0..m {
                    let x = input.get(i).copied().unwrap_or(0.0).clamp(domain[i].0.min(domain[i].1), domain[i].0.max(domain[i].1));
                    let (d0, d1) = domain[i];
                    let t = if d1 != d0 { (x - d0) / (d1 - d0) } else { 0.0 };
                    let v = encode[i].0 + t * (encode[i].1 - encode[i].0);
                    e[i] = v.clamp(0.0, (size[i] - 1) as f32);
                }
                if m == 1 {
                    let x = e[0];
                    let i0 = x.floor() as usize;
                    let i1 = (i0 + 1).min(size[0] - 1);
                    let f = x - i0 as f32;
                    for j in 0..n.min(out.len()) {
                        let a = samples.get(i0 * n + j).copied().unwrap_or(0.0);
                        let b = samples.get(i1 * n + j).copied().unwrap_or(0.0);
                        let v = a + (b - a) * f;
                        out[j] = (decode[j].0 + v * (decode[j].1 - decode[j].0)).clamp(range[j].0.min(range[j].1), range[j].0.max(range[j].1));
                    }
                } else {
                    // Multilinear interpolation over 2^m corners.
                    for j in 0..n.min(out.len()) {
                        let mut acc = 0f32;
                        for corner in 0..(1usize << m) {
                            let mut w = 1f32;
                            let mut idx = 0usize;
                            let mut stride = 1usize;
                            for i in 0..m {
                                let x = e[i];
                                let i0 = x.floor() as usize;
                                let f = x - i0 as f32;
                                let hi = corner >> i & 1 == 1;
                                let ii = if hi { (i0 + 1).min(size[i] - 1) } else { i0 };
                                w *= if hi { f } else { 1.0 - f };
                                idx += ii * stride;
                                stride *= size[i];
                            }
                            if w != 0.0 {
                                acc += w * samples.get(idx * n + j).copied().unwrap_or(0.0);
                            }
                        }
                        out[j] = (decode[j].0 + acc * (decode[j].1 - decode[j].0)).clamp(range[j].0.min(range[j].1), range[j].0.max(range[j].1));
                    }
                }
            }
            Function::Exponential { domain, c0, c1, n, range } => {
                let x = input.first().copied().unwrap_or(0.0).clamp(domain.0.min(domain.1), domain.0.max(domain.1));
                let xn = if *n == 1.0 { x } else { x.max(0.0).powf(*n) };
                for j in 0..c0.len().min(out.len()) {
                    let mut v = c0[j] + xn * (c1[j] - c0[j]);
                    if let Some(r) = range {
                        if let Some(&(lo, hi)) = r.get(j) {
                            v = v.clamp(lo.min(hi), lo.max(hi));
                        }
                    }
                    out[j] = v;
                }
            }
            Function::Stitching { domain, funcs, bounds, encode, .. } => {
                let x = input.first().copied().unwrap_or(0.0).clamp(domain.0.min(domain.1), domain.0.max(domain.1));
                let k = funcs.len();
                let mut i = 0;
                while i < bounds.len() && i + 1 < k && x >= bounds[i] {
                    i += 1;
                }
                let lo = if i == 0 { domain.0 } else { bounds[i - 1] };
                let hi = if i < bounds.len() { bounds[i] } else { domain.1 };
                let (e0, e1) = encode.get(i).copied().unwrap_or((0.0, 1.0));
                let t = if hi != lo { e0 + (x - lo) * (e1 - e0) / (hi - lo) } else { e0 };
                funcs[i].eval(&[t], out);
            }
            Function::PostScript { domain, range, code } => {
                let mut stack: Vec<PsVal> = Vec::with_capacity(32);
                for (i, d) in domain.iter().enumerate() {
                    let x = input.get(i).copied().unwrap_or(0.0).clamp(d.0.min(d.1), d.0.max(d.1));
                    stack.push(PsVal::Real(x as f64));
                }
                run_ps(code, &mut stack, 0);
                let n = range.len();
                let base = stack.len().saturating_sub(n);
                for j in 0..n.min(out.len()) {
                    let v = stack.get(base + j).map(|v| v.num()).unwrap_or(0.0) as f32;
                    out[j] = v.clamp(range[j].0.min(range[j].1), range[j].0.max(range[j].1));
                }
            }
            Function::Array(fs) => {
                let mut tmp = [0f32; 1];
                for (j, f) in fs.iter().enumerate() {
                    if j >= out.len() {
                        break;
                    }
                    f.eval(input, &mut tmp);
                    out[j] = tmp[0];
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PostScript calculator

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PsVal {
    Real(f64),
    Int(i64),
    Bool(bool),
}

impl PsVal {
    fn num(&self) -> f64 {
        match *self {
            PsVal::Real(r) => r,
            PsVal::Int(i) => i as f64,
            PsVal::Bool(b) => b as i64 as f64,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PsOp {
    Push(PsVal),
    Op(u8),
    /// if: index of block
    If(Box<Vec<PsOp>>),
    IfElse(Box<Vec<PsOp>>, Box<Vec<PsOp>>),
}

const OPS: &[&[u8]] = &[
    b"abs", b"add", b"atan", b"ceiling", b"cos", b"cvi", b"cvr", b"div", b"exp", b"floor", b"idiv", b"ln", b"log", b"mod",
    b"mul", b"neg", b"round", b"sin", b"sqrt", b"sub", b"truncate", b"and", b"bitshift", b"eq", b"false", b"ge", b"gt",
    b"le", b"lt", b"ne", b"not", b"or", b"true", b"xor", b"copy", b"dup", b"exch", b"index", b"pop", b"roll",
];

fn parse_ps(data: &[u8]) -> Option<Vec<PsOp>> {
    let mut lex = Lexer::new(data);
    if lex.next_token() != Token::BraceOpen {
        return None;
    }
    parse_block(&mut lex, 0)
}

fn parse_block(lex: &mut Lexer<'_>, depth: u32) -> Option<Vec<PsOp>> {
    if depth > 32 {
        return None;
    }
    let mut ops = Vec::new();
    let mut pending: Vec<Vec<PsOp>> = Vec::new();
    loop {
        match lex.next_token() {
            Token::BraceClose => return Some(ops),
            Token::Eof => return Some(ops),
            Token::Int(i) => ops.push(PsOp::Push(PsVal::Int(i))),
            Token::Real(r) => ops.push(PsOp::Push(PsVal::Real(r))),
            Token::BraceOpen => pending.push(parse_block(lex, depth + 1)?),
            Token::Keyword(k) => {
                if k == b"if" {
                    let b = pending.pop()?;
                    ops.push(PsOp::If(Box::new(b)));
                } else if k == b"ifelse" {
                    let b2 = pending.pop()?;
                    let b1 = pending.pop()?;
                    ops.push(PsOp::IfElse(Box::new(b1), Box::new(b2)));
                } else if let Some(i) = OPS.iter().position(|o| *o == k) {
                    ops.push(PsOp::Op(i as u8));
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

fn run_ps(code: &[PsOp], st: &mut Vec<PsVal>, depth: u32) {
    if depth > 32 {
        return;
    }
    macro_rules! pop {
        () => {
            match st.pop() {
                Some(v) => v,
                None => return,
            }
        };
    }
    for op in code {
        if st.len() > 1000 {
            return;
        }
        match op {
            PsOp::Push(v) => st.push(*v),
            PsOp::If(b) => {
                if let PsVal::Bool(true) = pop!() {
                    run_ps(b, st, depth + 1);
                }
            }
            PsOp::IfElse(a, b) => {
                if let PsVal::Bool(c) = pop!() {
                    run_ps(if c { a } else { b }, st, depth + 1);
                }
            }
            PsOp::Op(i) => {
                let name = OPS[*i as usize];
                match name {
                    b"abs" => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Int(i) => PsVal::Int(i.wrapping_abs()),
                            v => PsVal::Real(v.num().abs()),
                        });
                    }
                    b"neg" => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Int(i) => PsVal::Int(i.wrapping_neg()),
                            v => PsVal::Real(-v.num()),
                        });
                    }
                    b"add" | b"sub" | b"mul" => {
                        let b = pop!();
                        let a = pop!();
                        st.push(match (a, b) {
                            (PsVal::Int(x), PsVal::Int(y)) => PsVal::Int(match name {
                                b"add" => x.wrapping_add(y),
                                b"sub" => x.wrapping_sub(y),
                                _ => x.wrapping_mul(y),
                            }),
                            _ => PsVal::Real(match name {
                                b"add" => a.num() + b.num(),
                                b"sub" => a.num() - b.num(),
                                _ => a.num() * b.num(),
                            }),
                        });
                    }
                    b"div" => {
                        let b = pop!().num();
                        let a = pop!().num();
                        st.push(PsVal::Real(if b != 0.0 { a / b } else { 0.0 }));
                    }
                    b"idiv" | b"mod" => {
                        let b = pop!().num() as i64;
                        let a = pop!().num() as i64;
                        let v = if b == 0 { 0 } else if name == b"idiv" { a.wrapping_div(b) } else { a.wrapping_rem(b) };
                        st.push(PsVal::Int(v));
                    }
                    b"atan" => {
                        let den = pop!().num();
                        let num = pop!().num();
                        let mut a = num.atan2(den).to_degrees();
                        if a < 0.0 {
                            a += 360.0;
                        }
                        st.push(PsVal::Real(a));
                    }
                    b"ceiling" | b"floor" | b"round" | b"truncate" => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Int(i) => PsVal::Int(i),
                            v => {
                                let x = v.num();
                                PsVal::Real(match name {
                                    b"ceiling" => x.ceil(),
                                    b"floor" => x.floor(),
                                    b"round" => (x + 0.5).floor(),
                                    _ => x.trunc(),
                                })
                            }
                        });
                    }
                    b"cos" => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v.to_radians().cos()));
                    }
                    b"sin" => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v.to_radians().sin()));
                    }
                    b"sqrt" => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v.max(0.0).sqrt()));
                    }
                    b"exp" => {
                        let e = pop!().num();
                        let b = pop!().num();
                        st.push(PsVal::Real(b.powf(e)));
                    }
                    b"ln" => {
                        let v = pop!().num();
                        st.push(PsVal::Real(if v > 0.0 { v.ln() } else { 0.0 }));
                    }
                    b"log" => {
                        let v = pop!().num();
                        st.push(PsVal::Real(if v > 0.0 { v.log10() } else { 0.0 }));
                    }
                    b"cvi" => {
                        let v = pop!().num();
                        st.push(PsVal::Int(v.trunc() as i64));
                    }
                    b"cvr" => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v));
                    }
                    b"and" | b"or" | b"xor" => {
                        let b = pop!();
                        let a = pop!();
                        st.push(match (a, b) {
                            (PsVal::Bool(x), PsVal::Bool(y)) => PsVal::Bool(match name {
                                b"and" => x && y,
                                b"or" => x || y,
                                _ => x ^ y,
                            }),
                            (x, y) => {
                                let (x, y) = (x.num() as i64, y.num() as i64);
                                PsVal::Int(match name {
                                    b"and" => x & y,
                                    b"or" => x | y,
                                    _ => x ^ y,
                                })
                            }
                        });
                    }
                    b"not" => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Bool(b) => PsVal::Bool(!b),
                            v => PsVal::Int(!(v.num() as i64)),
                        });
                    }
                    b"bitshift" => {
                        let s = pop!().num() as i64;
                        let v = pop!().num() as i64;
                        st.push(PsVal::Int(if s >= 0 { v.wrapping_shl(s as u32) } else { v.wrapping_shr((-s) as u32) }));
                    }
                    b"eq" | b"ne" | b"ge" | b"gt" | b"le" | b"lt" => {
                        let b = pop!();
                        let a = pop!();
                        let r = match (a, b) {
                            (PsVal::Bool(x), PsVal::Bool(y)) => match name {
                                b"eq" => x == y,
                                b"ne" => x != y,
                                _ => false,
                            },
                            _ => {
                                let (x, y) = (a.num(), b.num());
                                match name {
                                    b"eq" => x == y,
                                    b"ne" => x != y,
                                    b"ge" => x >= y,
                                    b"gt" => x > y,
                                    b"le" => x <= y,
                                    _ => x < y,
                                }
                            }
                        };
                        st.push(PsVal::Bool(r));
                    }
                    b"true" => st.push(PsVal::Bool(true)),
                    b"false" => st.push(PsVal::Bool(false)),
                    b"dup" => {
                        let v = *st.last().unwrap_or(&PsVal::Int(0));
                        st.push(v);
                    }
                    b"pop" => {
                        st.pop();
                    }
                    b"exch" => {
                        let n = st.len();
                        if n >= 2 {
                            st.swap(n - 1, n - 2);
                        }
                    }
                    b"copy" => {
                        let n = pop!().num().max(0.0) as usize;
                        let len = st.len();
                        if n <= len {
                            for i in 0..n {
                                let v = st[len - n + i];
                                st.push(v);
                            }
                        }
                    }
                    b"index" => {
                        let n = pop!().num().max(0.0) as usize;
                        let len = st.len();
                        if n < len {
                            let v = st[len - 1 - n];
                            st.push(v);
                        }
                    }
                    b"roll" => {
                        let j = pop!().num() as i64;
                        let n = pop!().num().max(0.0) as usize;
                        let len = st.len();
                        if n > 0 && n <= len {
                            let s = &mut st[len - n..];
                            let k = j.rem_euclid(n as i64) as usize;
                            s.rotate_right(k);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_calc() {
        let code = parse_ps(b"{ 2 copy mul 3 1 roll add exch dup 0.5 gt { pop 1 } { } ifelse }").unwrap();
        let f = Function::PostScript { domain: vec![(0.0, 1.0), (0.0, 1.0)], range: vec![(0.0, 10.0), (0.0, 10.0)], code: Arc::new(code) };
        let mut out = [0f32; 2];
        f.eval(&[0.5, 0.25], &mut out);
        // stack after: (a+b)=0.75, a*b=0.125 -> exch -> 0.75 0.125 ; 0.125 > 0.5 false -> keep
        assert!((out[0] - 0.75).abs() < 1e-6 && (out[1] - 0.125).abs() < 1e-6, "{out:?}");
    }

    #[test]
    fn exponential() {
        let f = Function::Exponential { domain: (0.0, 1.0), c0: vec![0.0, 1.0], c1: vec![1.0, 0.0], n: 1.0, range: None };
        let mut out = [0f32; 2];
        f.eval(&[0.25], &mut out);
        assert_eq!(out, [0.25, 0.75]);
    }
}
