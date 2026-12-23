//! CMaps: character-code splitting, code -> CID mapping and ToUnicode
//! (code -> Unicode) mapping (ISO 32000-1 §9.7.5, §9.7.6, §9.10.3; Adobe
//! Technical Note #5014).
//!
//! Mappings are stored per code length (1-4 bytes) as sorted,
//! non-overlapping ranges searched with binary search. Later definitions
//! override earlier ones (mappings pulled in by `usecmap` are the base).
//!
//! The parser is a small PostScript tokenizer that only interprets the
//! CMap operators and ignores everything else, so the usual real-world
//! damage (missing `end...` keywords, wrong entry counts, odd-length or
//! spaced hex strings, comments, mismatched source lengths) is tolerated.

use crate::util::letters::Letters;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Maximum nesting of `usecmap` (and of CMap parsing in general per thread).
const MAX_USECMAP_DEPTH: u32 = 8;

/// One codespace range: `len` bytes, each byte `i` within `lo[i]..=hi[i]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Codespace {
    len: u8,
    lo: [u8; 4],
    hi: [u8; 4],
}

impl Codespace {
    fn matches(&self, bytes: &[u8]) -> bool {
        bytes.len() == self.len as usize
            && bytes.iter().enumerate().all(|(i, &b)| self.lo[i] <= b && b <= self.hi[i])
    }
}

/// A run of codes `lo..=hi` mapped to `val` (offset by `code - lo` where
/// the value type increments).
#[derive(Clone, Debug)]
struct Range<V> {
    lo: u32,
    hi: u32,
    val: V,
}

/// Value of a range entry, shifted when a range is split.
trait Offset: Clone {
    fn offset(&self, by: u32) -> Self;
}

/// A CID that increments along the range (cidrange).
impl Offset for u32 {
    fn offset(&self, by: u32) -> u32 {
        self.saturating_add(by)
    }
}

/// A CID shared by every code of the range (notdefrange).
#[derive(Clone, Copy, Debug)]
struct Fixed(u32);

impl Offset for Fixed {
    fn offset(&self, _by: u32) -> Fixed {
        *self
    }
}

/// A UTF-16 destination string (bfrange / bfchar).
impl Offset for Box<[u16]> {
    fn offset(&self, by: u32) -> Box<[u16]> {
        add_to_units(self, by)
    }
}

/// Adds `by` to the last UTF-16 unit, carrying into the previous ones. For
/// ranges that stay within the last byte this is the spec's "increment the
/// last byte"; on overflow it is the common tolerant interpretation.
fn add_to_units(units: &[u16], by: u32) -> Box<[u16]> {
    let mut v = units.to_vec();
    let mut carry = by as u64;
    for u in v.iter_mut().rev() {
        if carry == 0 {
            break;
        }
        let s = *u as u64 + carry;
        *u = s as u16;
        carry = s >> 16;
    }
    v.into_boxed_slice()
}

fn find<V>(ranges: &[Range<V>], code: u32) -> Option<&Range<V>> {
    let i = ranges.partition_point(|r| r.lo <= code);
    let r = ranges.get(i.checked_sub(1)?)?;
    (code <= r.hi).then_some(r)
}

fn be(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0u32, |acc, &b| (acc << 8) | b as u32)
}

fn max_code(len: usize) -> u32 {
    if len >= 4 {
        u32::MAX
    } else {
        (1u32 << (8 * len)) - 1
    }
}

/// A parsed CMap (encoding CMap or ToUnicode CMap).
#[derive(Clone, Debug)]
pub struct CMap {
    name: String,
    wmode: u8,
    /// Sorted by length, so the first match is the shortest code.
    codespace: Vec<Codespace>,
    /// Code length used when no codespace range is declared.
    fallback_len: u8,
    /// Indexed by code length - 1.
    cid: [Vec<Range<u32>>; 4],
    notdef: [Vec<Range<Fixed>>; 4],
    uni: [Vec<Range<Box<[u16]>>>; 4],
}

/// Overlay map of ranges where later insertions win.
struct RangeMap<V> {
    map: BTreeMap<u32, (u32, V)>,
}

impl<V: Offset> RangeMap<V> {
    fn new() -> Self {
        RangeMap { map: BTreeMap::new() }
    }

    fn insert(&mut self, lo: u32, hi: u32, val: V) {
        if lo > hi {
            return;
        }
        // A range starting before `lo` that reaches into it: keep its head,
        // and its tail if it extends past `hi`.
        if let Some((&plo, (phi, pval))) = self.map.range(..lo).next_back() {
            let (phi, pval) = (*phi, pval.clone());
            if phi >= lo {
                self.map.insert(plo, (lo - 1, pval.clone()));
                if phi > hi {
                    self.map.insert(hi + 1, (phi, pval.offset(hi + 1 - plo)));
                }
            }
        }
        // Ranges starting inside `lo..=hi`: drop them, keeping any tail.
        let inside: Vec<u32> = self.map.range(lo..=hi).map(|(&k, _)| k).collect();
        for k in inside {
            if let Some((khi, kval)) = self.map.remove(&k) {
                if khi > hi {
                    self.map.insert(hi + 1, (khi, kval.offset(hi + 1 - k)));
                }
            }
        }
        self.map.insert(lo, (hi, val));
    }

    fn into_vec(self) -> Vec<Range<V>> {
        self.map.into_iter().map(|(lo, (hi, val))| Range { lo, hi, val }).collect()
    }
}

struct Builder {
    name: String,
    wmode: u8,
    codespace: Vec<Codespace>,
    cid: [RangeMap<u32>; 4],
    notdef: [RangeMap<Fixed>; 4],
    uni: [RangeMap<Box<[u16]>>; 4],
}

impl Builder {
    fn new() -> Self {
        Builder {
            name: String::new(),
            wmode: 0,
            codespace: Vec::new(),
            cid: std::array::from_fn(|_| RangeMap::new()),
            notdef: std::array::from_fn(|_| RangeMap::new()),
            uni: std::array::from_fn(|_| RangeMap::new()),
        }
    }

    fn merge(&mut self, other: &CMap) {
        self.codespace.extend_from_slice(&other.codespace);
        for i in 0..4 {
            for r in &other.cid[i] {
                self.cid[i].insert(r.lo, r.hi, r.val);
            }
            for r in &other.notdef[i] {
                self.notdef[i].insert(r.lo, r.hi, r.val);
            }
            for r in &other.uni[i] {
                self.uni[i].insert(r.lo, r.hi, r.val.clone());
            }
        }
    }

    fn finish(self) -> CMap {
        let mut codespace = self.codespace;
        codespace.sort();
        codespace.dedup();
        let cid = self.cid.map(RangeMap::into_vec);
        let notdef = self.notdef.map(RangeMap::into_vec);
        let uni = self.uni.map(RangeMap::into_vec);
        // Without codespace ranges, split codes by the most used length.
        let (count, idx) = (0..4)
            .map(|i| (cid[i].len() + uni[i].len(), i))
            .max_by_key(|&(n, i)| (n, std::cmp::Reverse(i)))
            .unwrap_or((0, 1));
        let fallback_len = if count > 0 { idx as u8 + 1 } else { 2 };
        CMap { name: self.name, wmode: self.wmode, codespace, fallback_len, cid, notdef, uni }
    }
}

// ---------------------------------------------------------------------------
// Tokenizer

#[derive(Clone, Debug, PartialEq)]
enum Tok<'a> {
    Int(i64),
    Real(f64),
    Name(&'a [u8]),
    Str(Vec<u8>),
    Kw(&'a [u8]),
    ArrOpen,
    ArrClose,
    Other,
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0C | 0)
}

fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
    pushed: Option<Tok<'a>>,
}

impl<'a> Lexer<'a> {
    fn new(data: &'a [u8]) -> Self {
        Lexer { data, pos: 0, pushed: None }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn regular(&mut self) -> &'a [u8] {
        let start = self.pos;
        while let Some(c) = self.peek_byte() {
            if is_ws(c) || is_delim(c) {
                break;
            }
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    fn next(&mut self) -> Option<Tok<'a>> {
        if let Some(t) = self.pushed.take() {
            return Some(t);
        }
        loop {
            let c = self.peek_byte()?;
            if is_ws(c) {
                self.pos += 1;
                continue;
            }
            if c == b'%' {
                while let Some(c) = self.peek_byte() {
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                    self.pos += 1;
                }
                continue;
            }
            self.pos += 1;
            return Some(match c {
                b'(' => Tok::Str(self.literal_string()),
                b'<' if self.peek_byte() == Some(b'<') => {
                    self.pos += 1;
                    Tok::Other
                }
                b'<' => Tok::Str(self.hex_string()),
                b'>' => {
                    if self.peek_byte() == Some(b'>') {
                        self.pos += 1;
                    }
                    Tok::Other
                }
                b'[' => Tok::ArrOpen,
                b']' => Tok::ArrClose,
                b'/' => Tok::Name(self.regular()),
                b'{' | b'}' | b')' => Tok::Other,
                _ => {
                    self.pos -= 1;
                    let word = self.regular();
                    let text = std::str::from_utf8(word).unwrap_or("");
                    if let Ok(i) = text.parse::<i64>() {
                        Tok::Int(i)
                    } else if text.contains('.') && text.parse::<f64>().is_ok() {
                        Tok::Real(text.parse::<f64>().unwrap_or(0.0))
                    } else {
                        Tok::Kw(word)
                    }
                }
            });
        }
    }

    /// Reads a hex string after `<`. Whitespace is skipped; the string ends
    /// at `>` or at the first other non-hex byte (left unconsumed). An odd
    /// digit count is read as a number, i.e. padded with a leading zero.
    fn hex_string(&mut self) -> Vec<u8> {
        let mut nibbles = Vec::new();
        while let Some(c) = self.peek_byte() {
            if c == b'>' {
                self.pos += 1;
                break;
            }
            if let Some(v) = hex_val(c) {
                nibbles.push(v);
            } else if !is_ws(c) {
                break;
            }
            self.pos += 1;
        }
        if nibbles.len() % 2 == 1 {
            nibbles.insert(0, 0);
        }
        nibbles.as_chunks::<2>().0.iter().map(|p| (p[0] << 4) | p[1]).collect()
    }

    /// Reads a literal string after `(`.
    fn literal_string(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut depth = 1u32;
        while let Some(c) = self.peek_byte() {
            self.pos += 1;
            match c {
                b'\\' => {
                    let Some(e) = self.peek_byte() else { break };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match self.peek_byte() {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        b'\r' => {
                            if self.peek_byte() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        other => out.push(other),
                    }
                }
                b'(' => {
                    depth += 1;
                    out.push(c);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        out
    }

    /// Collects the operands of a `begin...` block up to its end keyword.
    /// Any other `end...` keyword also closes the block; any other keyword
    /// ends it without being consumed (missing end keyword).
    fn block(&mut self, end: &[u8]) -> Vec<Tok<'a>> {
        let mut out = Vec::new();
        while let Some(t) = self.next() {
            if let Tok::Kw(k) = t {
                if k != end && !k.starts_with(b"end") {
                    self.pushed = Some(t);
                }
                break;
            }
            out.push(t);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Operand helpers

/// A source code: 1-4 bytes.
fn src_code(t: &Tok) -> Option<(u32, usize)> {
    match t {
        Tok::Str(b) if (1..=4).contains(&b.len()) => Some((be(b), b.len())),
        _ => None,
    }
}

fn cid_value(t: &Tok) -> Option<u32> {
    match t {
        Tok::Int(i) => u32::try_from(*i).ok(),
        Tok::Real(f) if *f >= 0.0 && *f <= u32::MAX as f64 => Some(*f as u32),
        Tok::Str(b) if (1..=4).contains(&b.len()) => Some(be(b)),
        _ => None,
    }
}

fn utf16_units(bytes: &[u8]) -> Box<[u16]> {
    let padded;
    let bytes = if bytes.len() % 2 == 1 {
        padded = [&[0u8][..], bytes].concat();
        &padded[..]
    } else {
        bytes
    };
    bytes.as_chunks::<2>().0.iter().map(|&p| u16::from_be_bytes(p)).collect()
}

/// A Unicode destination: a UTF-16BE string or a glyph name.
fn uni_value(t: &Tok) -> Option<Box<[u16]>> {
    match t {
        Tok::Str(b) => Some(utf16_units(b)),
        Tok::Name(n) => {
            let s = super::glyphlist::name_to_unicode(&String::from_utf8_lossy(n))?;
            Some(s.encode_utf16().collect())
        }
        _ => None,
    }
}

/// Source range of a `...range` entry. The length is that of the first
/// code; a second code of a different length is reinterpreted numerically
/// and clamped to that length.
fn src_range(a: &Tok, b: &Tok) -> Option<(u32, u32, usize)> {
    let (lo, len) = src_code(a)?;
    let (hi, _) = src_code(b)?;
    let hi = hi.min(max_code(len));
    (lo <= hi).then_some((lo, hi, len))
}

fn add_codespace(b: &mut Builder, lo: &[u8], hi: &[u8]) {
    let len = lo.len().max(hi.len());
    if !(1..=4).contains(&len) {
        return;
    }
    let mut cs = Codespace { len: len as u8, lo: [0; 4], hi: [0; 4] };
    cs.lo[len - lo.len()..len].copy_from_slice(lo);
    cs.hi[len - hi.len()..len].copy_from_slice(hi);
    b.codespace.push(cs);
}

fn cid_block(toks: &[Tok], ranges: bool, mut add: impl FnMut(usize, u32, u32, u32)) {
    let mut i = 0;
    while i < toks.len() {
        if ranges {
            if let (Some((lo, hi, len)), Some(cid)) = (
                toks.get(i + 1).and_then(|b| src_range(&toks[i], b)),
                toks.get(i + 2).and_then(cid_value),
            ) {
                add(len, lo, hi, cid);
                i += 3;
                continue;
            }
        } else if let (Some((code, len)), Some(cid)) =
            (src_code(&toks[i]), toks.get(i + 1).and_then(cid_value))
        {
            add(len, code, code, cid);
            i += 2;
            continue;
        }
        i += 1;
    }
}

fn bfchar_block(b: &mut Builder, toks: &[Tok]) {
    let mut i = 0;
    while i < toks.len() {
        if let (Some((code, len)), Some(dst)) = (src_code(&toks[i]), toks.get(i + 1).and_then(uni_value)) {
            b.uni[len - 1].insert(code, code, dst);
            i += 2;
        } else {
            i += 1;
        }
    }
}

fn bfrange_block(b: &mut Builder, toks: &[Tok]) {
    let mut i = 0;
    while i < toks.len() {
        let Some((lo, hi, len)) = toks.get(i + 1).and_then(|t| src_range(&toks[i], t)) else {
            i += 1;
            continue;
        };
        match toks.get(i + 2) {
            Some(Tok::Str(dst)) => {
                b.uni[len - 1].insert(lo, hi, utf16_units(dst));
                i += 3;
            }
            Some(Tok::ArrOpen) => {
                let mut j = i + 3;
                let mut code = lo;
                while let Some(t) = toks.get(j) {
                    j += 1;
                    if *t == Tok::ArrClose {
                        break;
                    }
                    if let Some(dst) = uni_value(t) {
                        if code <= hi {
                            b.uni[len - 1].insert(code, code, dst);
                        }
                    }
                    code = code.saturating_add(1);
                }
                i = j;
            }
            Some(t @ Tok::Name(_)) => {
                if let (true, Some(dst)) = (lo == hi, uni_value(t)) {
                    b.uni[len - 1].insert(lo, lo, dst);
                }
                i += 3;
            }
            _ => i += 2,
        }
    }
}

thread_local! {
    static PARSE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct DepthGuard(u32);

impl DepthGuard {
    fn enter() -> DepthGuard {
        let d = PARSE_DEPTH.with(|c| {
            let d = c.get() + 1;
            c.set(d);
            d
        });
        DepthGuard(d)
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        PARSE_DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

impl CMap {
    /// Parse CMap/ToUnicode program text. `resolve` loads another CMap by
    /// name for `usecmap` (return None if unknown); nesting is limited to a
    /// few levels so cyclic references terminate.
    ///
    /// Fails only when the data contains no CMap constructs at all.
    pub fn parse(data: &[u8], resolve: &dyn Fn(&str) -> Option<Arc<CMap>>) -> Result<CMap, String> {
        let guard = DepthGuard::enter();
        let mut b = Builder::new();
        let mut lex = Lexer::new(data);
        let mut prev: [Option<Tok>; 2] = [None, None];
        let mut seen = false;
        while let Some(tok) = lex.next() {
            if let Tok::Kw(kw) = tok {
                match kw {
                    b"begincodespacerange" => {
                        let toks = lex.block(b"endcodespacerange");
                        let strs: Vec<&Vec<u8>> =
                            toks.iter().filter_map(|t| if let Tok::Str(s) = t { Some(s) } else { None }).collect();
                        for pair in strs.as_chunks::<2>().0 {
                            add_codespace(&mut b, pair[0], pair[1]);
                        }
                        seen = true;
                    }
                    b"begincidrange" | b"begincidchar" => {
                        let ranges = kw == b"begincidrange";
                        let end: &[u8] = if ranges { b"endcidrange" } else { b"endcidchar" };
                        let toks = lex.block(end);
                        cid_block(&toks, ranges, |len, lo, hi, cid| b.cid[len - 1].insert(lo, hi, cid));
                        seen = true;
                    }
                    b"beginnotdefrange" | b"beginnotdefchar" => {
                        let ranges = kw == b"beginnotdefrange";
                        let end: &[u8] = if ranges { b"endnotdefrange" } else { b"endnotdefchar" };
                        let toks = lex.block(end);
                        cid_block(&toks, ranges, |len, lo, hi, cid| b.notdef[len - 1].insert(lo, hi, Fixed(cid)));
                        seen = true;
                    }
                    b"beginbfchar" => {
                        bfchar_block(&mut b, &lex.block(b"endbfchar"));
                        seen = true;
                    }
                    b"beginbfrange" => {
                        bfrange_block(&mut b, &lex.block(b"endbfrange"));
                        seen = true;
                    }
                    b"usecmap" => {
                        if let Some(Tok::Name(n)) = &prev[1] {
                            seen = true;
                            if guard.0 <= MAX_USECMAP_DEPTH {
                                if let Some(used) = resolve(&String::from_utf8_lossy(n)) {
                                    b.merge(&used);
                                }
                            }
                        }
                    }
                    b"begincmap" => seen = true,
                    b"def" => match (&prev[0], &prev[1]) {
                        (Some(Tok::Name(b"CMapName")), Some(Tok::Name(n))) => {
                            b.name = String::from_utf8_lossy(n).into_owned();
                        }
                        (Some(Tok::Name(b"WMode")), Some(Tok::Int(w))) => {
                            b.wmode = u8::from(*w == 1);
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            prev = [prev[1].take(), Some(tok)];
        }
        if !seen {
            return Err("no CMap data found".to_string());
        }
        Ok(b.finish())
    }

    /// The predefined Identity-H / Identity-V CMap: every code maps to the
    /// CID of the same value. `two_byte` = false gives a 1-byte variant.
    pub fn identity(two_byte: bool, vertical: bool) -> CMap {
        let len: u8 = if two_byte { 2 } else { 1 };
        let mut cid: [Vec<Range<u32>>; 4] = Default::default();
        cid[len as usize - 1].push(Range { lo: 0, hi: max_code(len as usize), val: 0 });
        let hi = if two_byte { [0xFF, 0xFF, 0, 0] } else { [0xFF, 0, 0, 0] };
        CMap {
            name: if vertical { "Identity-V" } else { "Identity-H" }.to_string(),
            wmode: u8::from(vertical),
            codespace: vec![Codespace { len, lo: [0; 4], hi }],
            fallback_len: len,
            cid,
            notdef: Default::default(),
            uni: Default::default(),
        }
    }

    /// The CMap's name (`/CMapName`), empty when not given.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Writing mode: 0 = horizontal, 1 = vertical.
    pub fn wmode(&self) -> u8 {
        self.wmode
    }

    /// Splits the next character code off `bytes` per the codespace ranges
    /// (§9.7.6.2). Returns `(code, byte_len)`; `byte_len` is 0 only for
    /// empty input.
    ///
    /// For an invalid code (§9.7.6.3) the length is that of the shortest
    /// codespace range whose first byte matches, or 1 byte when none does;
    /// it is cut to the bytes available.
    pub fn next_code(&self, bytes: &[u8]) -> (u32, usize) {
        if bytes.is_empty() {
            return (0, 0);
        }
        let mut n = 1;
        if self.codespace.is_empty() {
            n = self.fallback_len as usize;
        } else {
            let mut partial = None;
            for cs in &self.codespace {
                let len = cs.len as usize;
                if len <= bytes.len() && cs.matches(&bytes[..len]) {
                    return (be(&bytes[..len]), len);
                }
                if partial.is_none() && cs.lo[0] <= bytes[0] && bytes[0] <= cs.hi[0] {
                    partial = Some(len);
                }
            }
            if let Some(len) = partial {
                n = len;
            }
        }
        let n = n.clamp(1, 4).min(bytes.len());
        (be(&bytes[..n]), n)
    }

    /// Maps a character code of `len` bytes to a CID; codes only covered by
    /// a notdef range give that range's CID. `None` when unmapped.
    pub fn code_to_cid(&self, code: u32, len: usize) -> Option<u32> {
        let i = len.checked_sub(1).filter(|&i| i < 4)?;
        if let Some(r) = find(&self.cid[i], code) {
            return Some(r.val.saturating_add(code - r.lo));
        }
        find(&self.notdef[i], code).map(|r| r.val.0)
    }

    /// Maps a character code of `len` bytes to Unicode via the bfchar /
    /// bfrange mappings. When the CMap has no mappings of that length at
    /// all, mappings of other lengths are tried (ToUnicode CMaps often use a
    /// code length different from the font's).
    pub fn code_to_unicode(&self, code: u32, len: usize) -> Option<Letters> {
        let exact = len.checked_sub(1).filter(|&i| i < 4);
        let hit = match exact {
            Some(i) if !self.uni[i].is_empty() => find(&self.uni[i], code),
            _ => (0..4)
                .filter(|&i| code <= max_code(i + 1))
                .find_map(|i| find(&self.uni[i], code)),
        }?;
        if let [u] = hit.val[..] {
            if let Some(c) = u16::try_from(u as u32 + (code - hit.lo)).ok().and_then(|u| char::from_u32(u as u32)) {
                return Some(c.into());
            }
        }
        let units = add_to_units(&hit.val, code - hit.lo);
        Some(char::decode_utf16(units.iter().copied()).map(|r| r.unwrap_or('\u{FFFD}')).collect::<String>().as_str().into())
    }
}

// ---------------------------------------------------------------------------
// The maps for Chinese, Japanese and Korean fonts

/// Adobe's maps, packed by `tools/mkcmaps.py`, which says how.
static PACKED: &[u8] = include_bytes!("cmaps.bin");

fn packed(name: &str) -> Option<Vec<u8>> {
    let mut d = PACKED;
    loop {
        let (n, rest) = d.split_first()?;
        let (found, rest) = rest.split_at_checked(*n as usize)?;
        let (size, rest) = rest.split_first_chunk::<4>()?;
        let (data, rest) = rest.split_at_checked(u32::from_le_bytes(*size) as usize)?;
        if found == name.as_bytes() {
            return Some(crate::filter::inflate::inflate_raw(data, data.len() * 3).0);
        }
        d = rest;
    }
}

/// Numbers in groups of 7 bits.
struct Numbers<'a>(std::slice::Iter<'a, u8>);

impl Numbers<'_> {
    fn next(&mut self) -> Option<u32> {
        let mut v = 0;
        for i in 0..5 {
            let b = *self.0.next()?;
            v |= ((b & 127) as u32) << (7 * i);
            if b < 128 {
                return Some(v);
            }
        }
        None
    }

    fn signed(&mut self) -> Option<i32> {
        self.next().map(|v| if v & 1 == 0 { (v >> 1) as i32 } else { -((v >> 1) as i32) - 1 })
    }

    fn ranges<V>(&mut self, of: impl Fn(u32) -> V) -> Option<[Vec<Range<V>>; 4]> {
        let mut out: [Vec<Range<V>>; 4] = Default::default();
        for rs in &mut out {
            let (mut code, mut cid) = (0u32, 0u32);
            for _ in 0..self.next()? {
                let lo = code.wrapping_add(self.next()?);
                let more = self.next()?;
                let val = cid.wrapping_add_signed(self.signed()?);
                rs.push(Range { lo, hi: lo + more, val: of(val) });
                (code, cid) = ((lo + more).wrapping_add(1), val.wrapping_add(more + 1));
            }
        }
        Some(out)
    }
}

impl CMap {
    fn unpack(name: &str, data: &[u8]) -> Option<CMap> {
        let mut d = Numbers(data.iter());
        let base: Vec<u8> = (0..d.next()?).map_while(|_| d.0.next().copied()).collect();
        let mut m = CMap { name: name.into(), wmode: d.next()? as u8, codespace: Vec::new(), fallback_len: 2, cid: Default::default(), notdef: Default::default(), uni: Default::default() };
        for _ in 0..d.next()? {
            let (len, lo, hi) = (d.next()?, d.next()?, d.next()?);
            let bytes = |v: u32| (v << (32 - 8 * len.clamp(1, 4))).to_be_bytes();
            m.codespace.push(Codespace { len: len as u8, lo: bytes(lo), hi: bytes(hi) });
        }
        m.codespace.sort();
        (m.cid, m.notdef) = (d.ranges(|v| v)?, d.ranges(Fixed)?);
        if base.is_empty() {
            return Some(m);
        }
        let mut b = Builder::new();
        b.merge(&*load_system_cmap(std::str::from_utf8(&base).ok()?)?);
        for i in 0..4 {
            m.cid[i].iter().for_each(|r| b.cid[i].insert(r.lo, r.hi, r.val));
            m.notdef[i].iter().for_each(|r| b.notdef[i].insert(r.lo, r.hi, r.val));
        }
        Some(CMap { name: m.name, wmode: m.wmode, ..b.finish() })
    }
}

/// The characters of the CIDs of a collection.
fn packed_characters(collection: &str) -> Option<Vec<u32>> {
    let data = packed(collection)?;
    let (mut d, mut last) = (Numbers(data.iter()), 0u32);
    Some(std::iter::from_fn(|| {
        let u = last.wrapping_add_signed(d.signed()?);
        last = u + 1;
        Some(u)
    })
    .collect())
}

// ---------------------------------------------------------------------------
// System CMap resources

const CMAP_ROOTS: &[&str] = &[
    "/usr/share/fonts/cmap",
    "/usr/share/poppler/cMap",
    "/usr/share/fonts/cMap",
    "/usr/local/share/fonts/cmap",
    "/usr/local/share/poppler/cMap",
    "/usr/share/ghostscript/Resource/CMap",
    "/opt/homebrew/share/poppler/cMap",
];

/// The resource roots that exist, each followed by its subdirectories
/// (`Adobe-Japan1`, ...).
fn search_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let mut out = Vec::new();
        for root in CMAP_ROOTS {
            let root = Path::new(root);
            if !root.is_dir() {
                continue;
            }
            out.push(root.to_path_buf());
            if let Ok(entries) = std::fs::read_dir(root) {
                let mut subs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                subs.sort();
                out.extend(subs);
            }
        }
        out
    })
}

/// Their entries among the packed maps are lists of characters.
const COLLECTIONS: [&str; 6] = ["Adobe-Japan1", "Adobe-GB1", "Adobe-CNS1", "Adobe-Korea1", "Adobe-KR", "Adobe-Japan2"];

fn valid_resource_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'+'))
}

/// Load a predefined CMap by name: one of Adobe's, else from system resource
/// dirs (e.g. /usr/share/fonts/cmap/<registry-ordering>/<name>,
/// /usr/share/poppler/cMap/*/<name>), resolving `usecmap` chains the same
/// way. Results, including failures, are cached for the process.
/// Identity-H and Identity-V are built in.
pub fn load_system_cmap(name: &str) -> Option<Arc<CMap>> {
    if !valid_resource_name(name) {
        return None;
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<CMap>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(name) {
        return hit.clone();
    }
    // The lock is not held while parsing: `usecmap` re-enters this function.
    let loaded = match name {
        "Identity-H" => Some(Arc::new(CMap::identity(true, false))),
        "Identity-V" => Some(Arc::new(CMap::identity(true, true))),
        _ => packed(name).filter(|_| !COLLECTIONS.contains(&name)).and_then(|d| CMap::unpack(name, &d)).or_else(|| search_dirs()
            .iter()
            .map(|d| d.join(name))
            .find(|p| p.is_file())
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|data| CMap::parse(&data, &load_system_cmap).ok()))
            .map(Arc::new),
    };
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), loaded.clone());
    loaded
}

/// CID to Unicode for a character collection (`Adobe-Japan1`, …): for one
/// that is not packed from a poppler-data style `cidToUnicode/<Registry>-<Ordering>` file (one hex
/// code point per CID), else the `<Registry>-<Ordering>-UCS2` CMap.
pub fn cid_to_unicode(collection: &str) -> Option<Arc<Vec<u32>>> {
    if !valid_resource_name(collection) {
        return None;
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<Vec<u32>>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(collection) {
        return hit.clone();
    }
    let roots = ["/usr/share/poppler/cidToUnicode", "/usr/local/share/poppler/cidToUnicode", "/opt/homebrew/share/poppler/cidToUnicode", "/usr/share/fonts/cidToUnicode"];
    let mut table: Option<Vec<u32>> = packed_characters(collection).filter(|_| COLLECTIONS.contains(&collection));
    for r in roots {
        if table.is_some() {
            break;
        }
        if let Ok(text) = std::fs::read_to_string(Path::new(r).join(collection)) {
            table = Some(text.lines().map(|l| u32::from_str_radix(l.split_whitespace().next().unwrap_or("0"), 16).unwrap_or(0)).collect());
            break;
        }
    }
    if table.is_none() {
        if let Some(cm) = load_system_cmap(&format!("{collection}-UCS2")) {
            let mut v = Vec::new();
            for cid in 0..65536u32 {
                let u = cm.code_to_unicode(cid, 2).and_then(|s| s.chars().next()).map(|c| c as u32).unwrap_or(0);
                v.push(u);
            }
            while v.last() == Some(&0) {
                v.pop();
            }
            if !v.is_empty() {
                table = Some(v);
            }
        }
    }
    let table = table.map(Arc::new);
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(collection.to_string(), table.clone());
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_resolve(_: &str) -> Option<Arc<CMap>> {
        None
    }

    fn parse(text: &str) -> CMap {
        CMap::parse(text.as_bytes(), &no_resolve).unwrap()
    }

    /// Splits a whole string into codes.
    fn codes(cm: &CMap, mut s: &[u8]) -> Vec<(u32, usize)> {
        let mut out = Vec::new();
        while !s.is_empty() {
            let (c, n) = cm.next_code(s);
            assert!(n >= 1 && n <= s.len());
            out.push((c, n));
            s = &s[n..];
        }
        out
    }

    #[test]
    fn send_sync() {
        fn check<T: Send + Sync>() {}
        check::<CMap>();
        check::<Arc<CMap>>();
    }

    #[test]
    fn identity() {
        let h = CMap::identity(true, false);
        assert_eq!(h.wmode(), 0);
        assert_eq!(h.name(), "Identity-H");
        assert_eq!(codes(&h, &[0x12, 0x34, 0x00, 0x41, 0x56]), vec![(0x1234, 2), (0x0041, 2), (0x56, 1)]);
        assert_eq!(h.code_to_cid(0x1234, 2), Some(0x1234));
        assert_eq!(h.code_to_cid(0xFFFF, 2), Some(0xFFFF));
        assert_eq!(h.code_to_cid(0x12, 1), None);
        assert_eq!(h.code_to_unicode(0x41, 2), None);
        let v = CMap::identity(true, true);
        assert_eq!(v.wmode(), 1);
        let one = CMap::identity(false, false);
        assert_eq!(codes(&one, b"AB"), vec![(0x41, 1), (0x42, 1)]);
        assert_eq!(one.code_to_cid(0x42, 1), Some(0x42));
        let sys = load_system_cmap("Identity-V").unwrap();
        assert_eq!(sys.wmode(), 1);
        assert_eq!(sys.code_to_cid(0x0102, 2), Some(0x0102));
    }

    const TO_UNICODE: &str = r#"
%!PS-Adobe-3.0 Resource-CMap
/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
5 beginbfchar
<0003> <0020>
<0024> <0041>
<00b2> <D835DC00>   % mathematical bold A, surrogate pair
<00c0> <00660066>   % ligature to two characters
<00c1> /fi
endbfchar
3 beginbfrange
<0044> <0046> <0061>
<0050> <0053> [<0058> <0059005A> <D83DDE00> /Euro]
<00F0> <00F2> <00FF>
endbfrange
endcmap
CMapName currentdict /CMap defineresource pop
end
end
"#;

    #[test]
    fn to_unicode_sample() {
        let cm = parse(TO_UNICODE);
        assert_eq!(cm.name(), "Adobe-Identity-UCS");
        let u = |c| cm.code_to_unicode(c, 2);
        assert_eq!(u(0x0003).as_deref(), Some(" "));
        assert_eq!(u(0x0024).as_deref(), Some("A"));
        assert_eq!(u(0x00b2).as_deref(), Some("\u{1D400}"));
        assert_eq!(u(0x00c0).as_deref(), Some("ff"));
        assert_eq!(u(0x00c1).as_deref(), Some("\u{FB01}"));
        assert_eq!(u(0x0044).as_deref(), Some("a"));
        assert_eq!(u(0x0046).as_deref(), Some("c"));
        assert_eq!(u(0x0047), None);
        assert_eq!(u(0x0050).as_deref(), Some("X"));
        assert_eq!(u(0x0051).as_deref(), Some("YZ"));
        assert_eq!(u(0x0052).as_deref(), Some("😀"));
        assert_eq!(u(0x0053).as_deref(), Some("€"));
        // Overflow of the last byte carries (tolerant interpretation).
        assert_eq!(u(0x00F0).as_deref(), Some("\u{FF}"));
        assert_eq!(u(0x00F1).as_deref(), Some("\u{100}"));
        assert_eq!(u(0x00F2).as_deref(), Some("\u{101}"));
        assert_eq!(u(0x0001), None);
        // 1-byte lookups fall back to the 2-byte table (no 1-byte entries).
        assert_eq!(cm.code_to_unicode(0x24, 1).as_deref(), Some("A"));
        assert_eq!(codes(&cm, &[0, 0x24, 0, 3]), vec![(0x24, 2), (3, 2)]);
        assert_eq!(cm.code_to_cid(0x24, 2), None);
    }

    #[test]
    fn overrides_split_ranges() {
        let cm = parse(
            "begincodespacerange <00> <FF> endcodespacerange\n\
             beginbfrange <20> <7E> <0020> endbfrange\n\
             beginbfchar <41> <0058> endbfchar\n\
             begincidrange <00> <FF> 100 endcidrange\n\
             begincidchar <10> 5 endcidchar\n\
             begincidrange <80> <8F> 1000 endcidrange",
        );
        let u = |c| cm.code_to_unicode(c, 1);
        assert_eq!(u(0x40).as_deref(), Some("@"));
        assert_eq!(u(0x41).as_deref(), Some("X"));
        assert_eq!(u(0x42).as_deref(), Some("B"));
        assert_eq!(u(0x7E).as_deref(), Some("~"));
        assert_eq!(u(0x7F), None);
        assert_eq!(cm.code_to_cid(0x0F, 1), Some(115));
        assert_eq!(cm.code_to_cid(0x10, 1), Some(5));
        assert_eq!(cm.code_to_cid(0x11, 1), Some(117));
        assert_eq!(cm.code_to_cid(0x7F, 1), Some(227));
        assert_eq!(cm.code_to_cid(0x80, 1), Some(1000));
        assert_eq!(cm.code_to_cid(0x8F, 1), Some(1015));
        assert_eq!(cm.code_to_cid(0x90, 1), Some(244));
        assert_eq!(cm.code_to_cid(0xFF, 1), Some(355));
    }

    #[test]
    fn malformed_to_unicode() {
        // No end keywords, odd and spaced hex, comments, mismatched source
        // lengths, wrong counts, 1-byte destination, name destinations.
        let cm = parse(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             2 begincodespacerange <00> <FF>\n\
             7 beginbfchar\n\
             <0 1> <00 4 1>  % spaced hex\n\
             <2> <42>\n\
             <03> <043>\n\
             <04> /Aacute <05> /uni0416 <06> /g123\n\
             3 beginbfrange\n\
             <20> <007E> <0020>\n\
             <0080> <82> [<0061> (b) <0063>]\n\
             <90> <8F> <0041>\n\
             endcmap end end",
        );
        let u = |c| cm.code_to_unicode(c, 1);
        assert_eq!(u(0x01).as_deref(), Some("A"));
        assert_eq!(u(0x02).as_deref(), Some("B"));
        assert_eq!(u(0x03).as_deref(), Some("C"));
        assert_eq!(u(0x04).as_deref(), Some("Á"));
        assert_eq!(u(0x05).as_deref(), Some("Ж"));
        assert_eq!(u(0x06), None);
        assert_eq!(u(0x20).as_deref(), Some(" "));
        assert_eq!(u(0x7E).as_deref(), Some("~"));
        assert_eq!(u(0x90), None);
        // 2-byte range entry <0080> <82>.
        assert_eq!(cm.code_to_unicode(0x80, 2).as_deref(), Some("a"));
        assert_eq!(cm.code_to_unicode(0x82, 2).as_deref(), Some("c"));
        assert_eq!(cm.code_to_unicode(0x81, 2).as_deref(), Some("b"));
        assert_eq!(codes(&cm, b"AB"), vec![(0x41, 1), (0x42, 1)]);
    }

    #[test]
    fn missing_codespace_and_errors() {
        let cm = parse("beginbfchar <0041> <0061> <0042> <0062> endbfchar");
        assert_eq!(codes(&cm, &[0, 0x41, 0]), vec![(0x41, 2), (0, 1)]);
        assert_eq!(cm.code_to_unicode(0x41, 2).as_deref(), Some("a"));
        assert!(CMap::parse(b"", &no_resolve).is_err());
        assert!(CMap::parse(b"hello world 1 2 3", &no_resolve).is_err());
        assert!(CMap::parse(&[0xFF, 0x00, 0x80], &no_resolve).is_err());
    }

    #[test]
    fn multi_byte_codespace_and_invalid_codes() {
        let cm = parse(
            "4 begincodespacerange <00> <80> <8140> <9FFC> <A0> <DF> <E040> <FCFC> endcodespacerange\n\
             1 begincidrange <8140> <817e> 633 endcidrange\n\
             1 beginnotdefrange <00> <1f> 231 endnotdefrange\n\
             /WMode 1 def /CMapName /Test-V def",
        );
        assert_eq!(cm.wmode(), 1);
        assert_eq!(cm.name(), "Test-V");
        assert_eq!(codes(&cm, &[0x41, 0x81, 0x40, 0xA5]), vec![(0x41, 1), (0x8140, 2), (0xA5, 1)]);
        // 0x81 0x20: second byte out of range -> partial match on the first
        // byte consumes 2 bytes; 0xFD matches nothing -> 1 byte.
        assert_eq!(codes(&cm, &[0x81, 0x20, 0xFD, 0x41]), vec![(0x8120, 2), (0xFD, 1), (0x41, 1)]);
        // Truncated code at the end of the string.
        assert_eq!(codes(&cm, &[0x41, 0x81]), vec![(0x41, 1), (0x81, 1)]);
        assert_eq!(cm.next_code(&[]), (0, 0));
        assert_eq!(cm.code_to_cid(0x8141, 2), Some(634));
        assert_eq!(cm.code_to_cid(0x05, 1), Some(231));
        assert_eq!(cm.code_to_cid(0x1F, 1), Some(231));
        assert_eq!(cm.code_to_cid(0x20, 1), None);
        assert_eq!(cm.code_to_cid(0x8140, 0), None);
        assert_eq!(cm.code_to_cid(0x8140, 5), None);
    }

    #[test]
    fn usecmap_with_resolver() {
        let base = Arc::new(parse(
            "begincodespacerange <0000> <FFFF> endcodespacerange\n\
             begincidrange <0000> <00FF> 0 endcidrange\n\
             beginbfrange <0041> <005A> <0061> endbfrange",
        ));
        let resolve = |n: &str| if n == "Base" { Some(base.clone()) } else { None };
        let cm = CMap::parse(
            b"/Base usecmap /Missing usecmap begincidchar <0041> 999 endcidchar /WMode 1 def",
            &resolve,
        )
        .unwrap();
        assert_eq!(cm.wmode(), 1);
        assert_eq!(cm.next_code(&[0, 0x41]), (0x41, 2));
        assert_eq!(cm.code_to_cid(0x41, 2), Some(999));
        assert_eq!(cm.code_to_cid(0x42, 2), Some(0x42));
        assert_eq!(cm.code_to_unicode(0x42, 2).as_deref(), Some("b"));
        // A self-referencing chain terminates.
        fn cyclic(_: &str) -> Option<Arc<CMap>> {
            CMap::parse(b"/Self usecmap begincidchar <01> 1 endcidchar", &cyclic).ok().map(Arc::new)
        }
        let cm = CMap::parse(b"/Self usecmap", &cyclic).unwrap();
        assert_eq!(cm.code_to_cid(1, 1), Some(1));
    }

    #[test]
    fn predefined_cmaps() {
        {
            let cm = load_system_cmap("90ms-RKSJ-H").unwrap();
            assert_eq!(cm.wmode(), 0);
            assert_eq!(cm.name(), "90ms-RKSJ-H");
            let c = codes(&cm, &[0x41, 0x81, 0x40, 0x81, 0x41]);
            assert_eq!(c, vec![(0x41, 1), (0x8140, 2), (0x8141, 2)]);
            assert_eq!(cm.code_to_cid(0x20, 1), Some(231));
            assert_eq!(cm.code_to_cid(0x41, 1), Some(264));
            assert_eq!(cm.code_to_cid(0x8140, 2), Some(633));
            assert_eq!(cm.code_to_cid(0x8141, 2), Some(634));
            assert_eq!(cm.code_to_cid(0x05, 1), Some(231));
            let v = load_system_cmap("90ms-RKSJ-V").unwrap();
            assert_eq!(v.wmode(), 1);
            assert_eq!(v.code_to_cid(0x8140, 2), Some(633));
            assert_eq!(v.code_to_cid(0x8141, 2), Some(7887));
            assert_eq!(v.code_to_cid(0x41, 1), Some(264));
            assert!(Arc::ptr_eq(&cm, &load_system_cmap("90ms-RKSJ-H").unwrap()));
        }
        {
            let cm = load_system_cmap("UniJIS-UCS2-H").unwrap();
            assert_eq!(cm.next_code(&[0x30, 0x00]), (0x3000, 2));
            assert_eq!(cm.code_to_cid(0x0041, 2), Some(34));
            assert_eq!(cm.code_to_cid(0x005C, 2), Some(97));
            assert_eq!(cm.code_to_cid(0x3000, 2), Some(633));
            assert_eq!(cm.code_to_cid(0x3001, 2), Some(634));
            assert_eq!(cm.code_to_cid(0x0005, 2), Some(1));
            let v = load_system_cmap("UniJIS-UCS2-V").unwrap();
            assert_eq!(v.wmode(), 1);
            assert_eq!(v.code_to_cid(0x3000, 2), Some(633));
            assert_eq!(v.code_to_cid(0x3001, 2), Some(7887));
        }
        {
            let cm = load_system_cmap("GBK-EUC-H").unwrap();
            assert_eq!(codes(&cm, &[0x41, 0x81, 0x40]), vec![(0x41, 1), (0x8140, 2)]);
            assert_eq!(cm.code_to_cid(0x21, 1), Some(814));
            assert_eq!(cm.code_to_cid(0x41, 1), Some(846));
            assert_eq!(cm.code_to_cid(0x8140, 2), Some(10072));
            assert_eq!(cm.code_to_cid(0x8179, 2), Some(8281));
            assert_eq!(cm.code_to_cid(0x05, 1), Some(7716));
            let v = load_system_cmap("GBK-EUC-V").unwrap();
            assert_eq!(v.wmode(), 1);
            assert_eq!(v.code_to_cid(0x8140, 2), Some(10072));
        }
        {
            let cm = load_system_cmap("UniJIS-UTF16-H").unwrap();
            assert_eq!(cm.next_code(&[0xD8, 0x40, 0xDC, 0x0B]), (0xD840DC0B, 4));
            assert_eq!(cm.next_code(&[0x00, 0x41]), (0x41, 2));
            assert_eq!(cm.code_to_cid(0x41, 2), Some(34));
        }
        if let Some(cm) = load_system_cmap("Adobe-Japan1-UCS2") {
            assert_eq!(cm.code_to_unicode(0x003D, 2).as_deref(), Some("\u{A5}"));
            assert_eq!(cm.code_to_unicode(0x0022, 2).as_deref(), Some("A"));
        }
        assert!(load_system_cmap("No-Such-CMap").is_none());
        assert!(load_system_cmap("../../etc/passwd").is_none());
        assert!(load_system_cmap("").is_none());
    }

    /// Every predefined CMap installed on the system parses and is usable.
    #[test]
    fn all_system_cmaps_parse() {
        for dir in search_dirs() {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for e in entries.flatten() {
                let path = e.path();
                if !path.is_file() {
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                let cm = load_system_cmap(&name).unwrap_or_else(|| panic!("{}", path.display()));
                // The packed ones are what they were made from, or newer.
                if packed(&name).is_some() {
                    let there = CMap::parse(&std::fs::read(&path).unwrap(), &load_system_cmap).unwrap();
                    assert_eq!((cm.wmode(), &cm.codespace), (there.wmode(), &there.codespace), "{name}");
                    let (mut same, mut all) = (0, 0);
                    for (len, rs) in there.cid.iter().enumerate() {
                        for c in rs.iter().flat_map(|r| [r.lo, r.hi]) {
                            all += 1;
                            same += usize::from(cm.code_to_cid(c, len + 1) == there.code_to_cid(c, len + 1));
                        }
                    }
                    assert!(same * 100 >= all * 97, "{name}: {same} of {all}");
                }
                if !name.starts_with("Identity") {
                    assert!(!cm.codespace.is_empty(), "{name}");
                }
                let _ = codes(&cm, b"\x00\x41\x81\x40\xFF\xFF\xD8\x00\xDC\x00");
            }
        }
    }

    #[test]
    fn characters_of_collections() {
        for (c, cid, u) in [("Adobe-Japan1", 34, 'A'), ("Adobe-Japan1", 264, 'A'), ("Adobe-Japan1", 843, 'あ'), ("Adobe-GB1", 4559, '中'), ("Adobe-Korea1", 1086, '가'), ("Adobe-CNS1", 595, '一')] {
            assert_eq!(cid_to_unicode(c).unwrap().get(cid).copied().and_then(char::from_u32), Some(u), "{c} {cid}");
        }
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn exercise(cm: &CMap, rng: &mut Rng) {
        let bytes: Vec<u8> = (0..rng.below(40)).map(|_| rng.next() as u8).collect();
        for (code, len) in codes(cm, &bytes) {
            let _ = cm.code_to_cid(code, len);
            let _ = cm.code_to_unicode(code, len);
        }
        let _ = cm.code_to_cid(rng.next() as u32, rng.below(7));
        let _ = cm.code_to_unicode(rng.next() as u32, rng.below(7));
    }

    #[test]
    fn fuzz_random_bytes() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..2000 {
            let data: Vec<u8> = (0..rng.below(300)).map(|_| rng.next() as u8).collect();
            if let Ok(cm) = CMap::parse(&data, &no_resolve) {
                exercise(&cm, &mut rng);
            }
        }
    }

    #[test]
    fn fuzz_token_soup() {
        const VOCAB: &[&str] = &[
            "begincodespacerange", "endcodespacerange", "begincidrange", "endcidrange",
            "begincidchar", "endcidchar", "beginnotdefrange", "endnotdefrange", "beginnotdefchar",
            "endnotdefchar", "beginbfchar", "endbfchar", "beginbfrange", "endbfrange", "usecmap",
            "def", "/WMode", "/CMapName", "/X", "/space", "/f_i", "[", "]", "<", ">", "<<", ">>", "(",
            ")", "(a\\", "%c\n", "{", "}", "0", "1", "-5", "65535", "4294967296", "99999999999999999999",
            "1.5", "<00>", "<FF>", "<0000>", "<FFFF>", "<000000>", "<FFFFFFFF>", "<FFFFFFFFFF>", "<>",
            "<D800>", "<DC00>", "<0>", "<1 2 3>", "<zz>", "\\", "#", "\0", "begincmap", "endcmap",
        ];
        let mut rng = Rng(0x0123_4567_89AB_CDEF);
        for _ in 0..3000 {
            let mut text = String::new();
            for _ in 0..rng.below(120) {
                text.push_str(VOCAB[rng.below(VOCAB.len())]);
                text.push(if rng.below(4) == 0 { '\n' } else { ' ' });
            }
            if let Ok(cm) = CMap::parse(text.as_bytes(), &no_resolve) {
                for _ in 0..4 {
                    exercise(&cm, &mut rng);
                }
            }
        }
    }

    #[test]
    fn large_to_unicode_is_fast() {
        let mut text = String::from("begincodespacerange <0000> <FFFF> endcodespacerange\n");
        for block in 0..655 {
            text.push_str("100 beginbfchar\n");
            for k in 0..100u32 {
                let c = block * 100 + k;
                text.push_str(&format!("<{c:04X}> <{:04X}>\n", 0x4E00 + (c % 0x5000)));
            }
            text.push_str("endbfchar\n");
        }
        let t = std::time::Instant::now();
        let cm = parse(&text);
        for c in 0..65500u32 {
            assert_eq!(
                cm.code_to_unicode(c, 2).unwrap().chars().next(),
                char::from_u32(0x4E00 + (c % 0x5000))
            );
        }
        assert!(t.elapsed().as_secs() < 5);
    }
}
