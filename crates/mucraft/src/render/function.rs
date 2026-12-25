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
        /// The same, when it is simple.
        straight: Option<Straight>,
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
                let whole = bps as usize / 8;
                if bps % 8 == 0 {
                    samples.extend(data.chunks_exact(whole).take(total).map(|b| (b.iter().fold(0u64, |v, &b| v << 8 | b as u64) as f64 / maxv) as f32));
                    bitpos = samples.len() * bps as usize;
                }
                for _ in samples.len()..total {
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
                Function::calculator(domain, range, code)
            }
            _ => return None,
        };
        Some(Arc::new(f))
    }

    fn calculator(domain: Vec<(f32, f32)>, range: Vec<(f32, f32)>, code: Vec<PsOp>) -> Function {
        let straight = Straight::of(&code, domain.len(), range.len());
        Function::PostScript { domain, range, code: Arc::new(code), straight }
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
            Function::PostScript { domain, range, straight: Some(s), .. } => s.eval(domain, range, input, out),
            Function::PostScript { domain, range, code, .. } => {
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

/// The places of the names in [`OPS`].
mod op {
    pub const ABS: u8 = 0;
    pub const ADD: u8 = 1;
    pub const ATAN: u8 = 2;
    pub const CEILING: u8 = 3;
    pub const COS: u8 = 4;
    pub const CVI: u8 = 5;
    pub const CVR: u8 = 6;
    pub const DIV: u8 = 7;
    pub const EXP: u8 = 8;
    pub const FLOOR: u8 = 9;
    pub const IDIV: u8 = 10;
    pub const LN: u8 = 11;
    pub const LOG: u8 = 12;
    pub const MOD: u8 = 13;
    pub const MUL: u8 = 14;
    pub const NEG: u8 = 15;
    pub const ROUND: u8 = 16;
    pub const SIN: u8 = 17;
    pub const SQRT: u8 = 18;
    pub const SUB: u8 = 19;
    pub const TRUNCATE: u8 = 20;
    pub const AND: u8 = 21;
    pub const BITSHIFT: u8 = 22;
    pub const EQ: u8 = 23;
    pub const FALSE: u8 = 24;
    pub const GE: u8 = 25;
    pub const GT: u8 = 26;
    pub const LE: u8 = 27;
    pub const LT: u8 = 28;
    pub const NE: u8 = 29;
    pub const NOT: u8 = 30;
    pub const OR: u8 = 31;
    pub const TRUE: u8 = 32;
    pub const XOR: u8 = 33;
    pub const COPY: u8 = 34;
    pub const DUP: u8 = 35;
    pub const EXCH: u8 = 36;
    pub const INDEX: u8 = 37;
    pub const POP: u8 = 38;
    pub const ROLL: u8 = 39;
}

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

/// A calculator that only does arithmetic, always the same: what is on its
/// stack is known beforehand, so moving it about takes no time.
#[derive(Debug, Clone)]
pub struct Straight {
    /// The first values: room for the inputs, then constants.
    first: Vec<f64>,
    /// What gives each of the next values: an operator, of one or two earlier
    /// ones.
    steps: Vec<(u8, u8, u8)>,
    out: Vec<u8>,
}

impl Straight {
    /// Values there may be.
    const MOST: usize = 128;

    fn of(code: &[PsOp], inputs: usize, outputs: usize) -> Option<Straight> {
        let mut first = vec![0.0; inputs];
        first.extend(code.iter().filter_map(|o| if let PsOp::Push(v) = o { Some(v.num()) } else { None }));
        if first.len() > Self::MOST {
            return None;
        }
        let mut constant = inputs;
        let mut steps: Vec<(u8, u8, u8)> = Vec::new();
        let mut st: Vec<usize> = (0..inputs).collect();
        for op in code {
            let PsOp::Op(op) = op else {
                let PsOp::Push(PsVal::Int(_) | PsVal::Real(_)) = op else { return None };
                st.push(constant);
                constant += 1;
                continue;
            };
            // A number of values, which has to be written in the code.
            let mut count = || {
                let i = st.pop()?;
                (inputs..first.len()).contains(&i).then(|| first[i])
            };
            match *op {
                op::ADD | op::SUB | op::MUL | op::DIV | op::EXP | op::ATAN => {
                    let (b, a) = (st.pop()?, st.pop()?);
                    st.push(first.len() + steps.len());
                    steps.push((*op, a as u8, b as u8));
                }
                op::ABS | op::NEG | op::CEILING | op::FLOOR | op::ROUND | op::TRUNCATE | op::CVI | op::SQRT | op::SIN | op::COS | op::LN | op::LOG => {
                    let a = st.pop()?;
                    st.push(first.len() + steps.len());
                    steps.push((*op, a as u8, 0));
                }
                op::CVR => _ = st.last()?,
                op::DUP => st.push(*st.last()?),
                op::POP => _ = st.pop()?,
                op::EXCH => {
                    let (b, a) = (st.pop()?, st.pop()?);
                    st.extend([b, a]);
                }
                op::COPY => {
                    let n = count()?.max(0.0) as usize;
                    let from = st.len().checked_sub(n)?;
                    st.extend_from_within(from..);
                }
                op::INDEX => {
                    let n = count()?.max(0.0) as usize;
                    st.push(st[st.len().checked_sub(n + 1)?]);
                }
                op::ROLL => {
                    let (j, n) = (count()? as i64, count()?.max(0.0) as usize);
                    let from = st.len().checked_sub(n)?;
                    if n > 0 {
                        st[from..].rotate_right(j.rem_euclid(n as i64) as usize);
                    }
                }
                _ => return None,
            }
            if first.len() + steps.len() > Self::MOST || st.len() > 1000 {
                return None;
            }
        }
        // Only what the result needs is worked out.
        let out = st.split_off(st.len().checked_sub(outputs)?);
        let mut used = [false; Self::MOST];
        out.iter().for_each(|&i| used[i] = true);
        for (k, s) in steps.iter().enumerate().rev().filter(|(k, _)| *k + first.len() < Self::MOST) {
            if used[k + first.len()] {
                (used[s.1 as usize], used[s.2 as usize]) = (true, true);
            }
        }
        let mut now = [0u8; Self::MOST];
        let mut kept = Vec::new();
        for (k, s) in steps.iter().enumerate() {
            if used[k + first.len()] {
                now[k + first.len()] = (first.len() + kept.len()) as u8;
                let at = |i: u8| if (i as usize) < first.len() { i } else { now[i as usize] };
                kept.push((s.0, at(s.1), at(s.2)));
            }
        }
        let out = out.iter().map(|&i| if i < first.len() { i as u8 } else { now[i] }).collect();
        Some(Straight { first, steps: kept, out })
    }

    fn eval(&self, domain: &[(f32, f32)], range: &[(f32, f32)], input: &[f32], out: &mut [f32]) {
        let mut v = [0f64; Self::MOST];
        v[..self.first.len()].copy_from_slice(&self.first);
        for (i, (v, d)) in v.iter_mut().zip(domain).enumerate() {
            *v = input.get(i).copied().unwrap_or(0.0).clamp(d.0.min(d.1), d.0.max(d.1)) as f64;
        }
        for (k, &(op, a, b)) in self.steps.iter().enumerate() {
            let (a, b) = (v[a as usize % Self::MOST], v[b as usize % Self::MOST]);
            v[(self.first.len() + k) % Self::MOST] = match op {
                op::ADD => a + b,
                op::SUB => a - b,
                op::MUL => a * b,
                op::DIV => if b != 0.0 { a / b } else { 0.0 },
                op::EXP => a.powf(b),
                op::ATAN => {
                    let d = a.atan2(b).to_degrees();
                    if d < 0.0 { d + 360.0 } else { d }
                }
                op::ABS => a.abs(),
                op::NEG => -a,
                op::CEILING => a.ceil(),
                op::FLOOR => a.floor(),
                op::ROUND => (a + 0.5).floor(),
                op::TRUNCATE | op::CVI => a.trunc(),
                op::SQRT => a.max(0.0).sqrt(),
                op::SIN => a.to_radians().sin(),
                op::COS => a.to_radians().cos(),
                op::LN => if a > 0.0 { a.ln() } else { 0.0 },
                _ => if a > 0.0 { a.log10() } else { 0.0 },
            };
        }
        for ((o, &i), r) in out.iter_mut().zip(&self.out).zip(range) {
            *o = (v[i as usize % Self::MOST] as f32).clamp(r.0.min(r.1), r.0.max(r.1));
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
                let name = *i;
                match name {
                    op::ABS => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Int(i) => PsVal::Int(i.wrapping_abs()),
                            v => PsVal::Real(v.num().abs()),
                        });
                    }
                    op::NEG => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Int(i) => PsVal::Int(i.wrapping_neg()),
                            v => PsVal::Real(-v.num()),
                        });
                    }
                    op::ADD | op::SUB | op::MUL => {
                        let b = pop!();
                        let a = pop!();
                        st.push(match (a, b) {
                            (PsVal::Int(x), PsVal::Int(y)) => PsVal::Int(match name {
                                op::ADD => x.wrapping_add(y),
                                op::SUB => x.wrapping_sub(y),
                                _ => x.wrapping_mul(y),
                            }),
                            _ => PsVal::Real(match name {
                                op::ADD => a.num() + b.num(),
                                op::SUB => a.num() - b.num(),
                                _ => a.num() * b.num(),
                            }),
                        });
                    }
                    op::DIV => {
                        let b = pop!().num();
                        let a = pop!().num();
                        st.push(PsVal::Real(if b != 0.0 { a / b } else { 0.0 }));
                    }
                    op::IDIV | op::MOD => {
                        let b = pop!().num() as i64;
                        let a = pop!().num() as i64;
                        let v = if b == 0 { 0 } else if name == op::IDIV { a.wrapping_div(b) } else { a.wrapping_rem(b) };
                        st.push(PsVal::Int(v));
                    }
                    op::ATAN => {
                        let den = pop!().num();
                        let num = pop!().num();
                        let mut a = num.atan2(den).to_degrees();
                        if a < 0.0 {
                            a += 360.0;
                        }
                        st.push(PsVal::Real(a));
                    }
                    op::CEILING | op::FLOOR | op::ROUND | op::TRUNCATE => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Int(i) => PsVal::Int(i),
                            v => {
                                let x = v.num();
                                PsVal::Real(match name {
                                    op::CEILING => x.ceil(),
                                    op::FLOOR => x.floor(),
                                    op::ROUND => (x + 0.5).floor(),
                                    _ => x.trunc(),
                                })
                            }
                        });
                    }
                    op::COS => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v.to_radians().cos()));
                    }
                    op::SIN => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v.to_radians().sin()));
                    }
                    op::SQRT => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v.max(0.0).sqrt()));
                    }
                    op::EXP => {
                        let e = pop!().num();
                        let b = pop!().num();
                        st.push(PsVal::Real(b.powf(e)));
                    }
                    op::LN => {
                        let v = pop!().num();
                        st.push(PsVal::Real(if v > 0.0 { v.ln() } else { 0.0 }));
                    }
                    op::LOG => {
                        let v = pop!().num();
                        st.push(PsVal::Real(if v > 0.0 { v.log10() } else { 0.0 }));
                    }
                    op::CVI => {
                        let v = pop!().num();
                        st.push(PsVal::Int(v.trunc() as i64));
                    }
                    op::CVR => {
                        let v = pop!().num();
                        st.push(PsVal::Real(v));
                    }
                    op::AND | op::OR | op::XOR => {
                        let b = pop!();
                        let a = pop!();
                        st.push(match (a, b) {
                            (PsVal::Bool(x), PsVal::Bool(y)) => PsVal::Bool(match name {
                                op::AND => x && y,
                                op::OR => x || y,
                                _ => x ^ y,
                            }),
                            (x, y) => {
                                let (x, y) = (x.num() as i64, y.num() as i64);
                                PsVal::Int(match name {
                                    op::AND => x & y,
                                    op::OR => x | y,
                                    _ => x ^ y,
                                })
                            }
                        });
                    }
                    op::NOT => {
                        let v = pop!();
                        st.push(match v {
                            PsVal::Bool(b) => PsVal::Bool(!b),
                            v => PsVal::Int(!(v.num() as i64)),
                        });
                    }
                    op::BITSHIFT => {
                        let s = pop!().num() as i64;
                        let v = pop!().num() as i64;
                        st.push(PsVal::Int(if s >= 0 { v.wrapping_shl(s as u32) } else { v.wrapping_shr((-s) as u32) }));
                    }
                    op::EQ | op::NE | op::GE | op::GT | op::LE | op::LT => {
                        let b = pop!();
                        let a = pop!();
                        let r = match (a, b) {
                            (PsVal::Bool(x), PsVal::Bool(y)) => match name {
                                op::EQ => x == y,
                                op::NE => x != y,
                                _ => false,
                            },
                            _ => {
                                let (x, y) = (a.num(), b.num());
                                match name {
                                    op::EQ => x == y,
                                    op::NE => x != y,
                                    op::GE => x >= y,
                                    op::GT => x > y,
                                    op::LE => x <= y,
                                    _ => x < y,
                                }
                            }
                        };
                        st.push(PsVal::Bool(r));
                    }
                    op::TRUE => st.push(PsVal::Bool(true)),
                    op::FALSE => st.push(PsVal::Bool(false)),
                    op::DUP => {
                        let v = *st.last().unwrap_or(&PsVal::Int(0));
                        st.push(v);
                    }
                    op::POP => {
                        st.pop();
                    }
                    op::EXCH => {
                        let n = st.len();
                        if n >= 2 {
                            st.swap(n - 1, n - 2);
                        }
                    }
                    op::COPY => {
                        let n = pop!().num().max(0.0) as usize;
                        let len = st.len();
                        if n <= len {
                            for i in 0..n {
                                let v = st[len - n + i];
                                st.push(v);
                            }
                        }
                    }
                    op::INDEX => {
                        let n = pop!().num().max(0.0) as usize;
                        let len = st.len();
                        if n < len {
                            let v = st[len - 1 - n];
                            st.push(v);
                        }
                    }
                    op::ROLL => {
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
        let f = Function::calculator(vec![(0.0, 1.0), (0.0, 1.0)], vec![(0.0, 10.0), (0.0, 10.0)], code);
        let mut out = [0f32; 2];
        f.eval(&[0.5, 0.25], &mut out);
        // stack after: (a+b)=0.75, a*b=0.125 -> exch -> 0.75 0.125 ; 0.125 > 0.5 false -> keep
        assert!((out[0] - 0.75).abs() < 1e-6 && (out[1] - 0.125).abs() < 1e-6, "{out:?}");
    }

    #[test]
    fn a_calculator_without_branches() {
        let codes = [
            &b"{ 1 exch 1 exch 1 exch dup 1 exch sub exch 5 -1 roll 1 exch sub 5 1 roll 4 -1 roll 1 exch sub 4 1 roll 3 -1 roll 1 exch sub 3 1 roll 2 -1 roll 1 exch sub exch pop }"[..],
            b"{ 2 index 0.3 mul 2 copy exch div 5 1 roll add neg abs 3 copy sqrt exch 7 cvi 2.5 atan mul }",
            b"{ dup floor exch 0.4 exp ceiling }",
            b"{ pop 0.5 -3 truncate 4 ln }",
        ];
        for code in codes {
            let of = |c: &[u8]| Function::calculator(vec![(0.0, 1.0); 3], vec![(-9.0, 9.0); 4], parse_ps(c).unwrap());
            let quick = of(code);
            let Function::PostScript { domain, range, code, straight: Some(s) } = &quick else { panic!("not without branches") };
            assert!(s.steps.len() < code.len());
            let slow = Function::PostScript { domain: domain.clone(), range: range.clone(), code: code.clone(), straight: None };
            for x in [[0.0, 0.0, 0.0], [0.25, 0.5, 1.0], [0.9, 0.1, 0.3], [2.0, -1.0, 0.7]] {
                let (mut a, mut b) = ([0f32; 4], [0f32; 4]);
                quick.eval(&x, &mut a);
                slow.eval(&x, &mut b);
                assert_eq!(a, b, "{x:?}");
            }
        }
        assert!(Straight::of(&parse_ps(b"{ dup 0.5 gt { pop 1 } if }").unwrap(), 1, 1).is_none());
        assert!(Straight::of(&parse_ps(b"{ add }").unwrap(), 1, 1).is_none());
    }

    #[test]
    fn exponential() {
        let f = Function::Exponential { domain: (0.0, 1.0), c0: vec![0.0, 1.0], c1: vec![1.0, 0.0], n: 1.0, range: None };
        let mut out = [0f32; 2];
        f.eval(&[0.25], &mut out);
        assert_eq!(out, [0.25, 0.75]);
    }
}
