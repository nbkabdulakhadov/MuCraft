//! Values, texts, keys and objects of scripts.

use crate::js::bigint::BigInt;
use crate::js::regex::Regex;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::{Rc, Weak};

// ---------------------------------------------------------------------------
// Texts

/// A text. Its units are those of UTF-16; a half of a pair that stands alone
/// is kept as a character of a private plane ([`LONE`]).
#[derive(Clone)]
pub struct Str(Rc<Text>);

struct Text {
    flat: OnceCell<Box<str>>,
    /// Texts that are put together are only joined when somebody looks.
    parts: RefCell<Option<(Str, Str)>>,
    bytes: usize,
    depth: u32,
    /// 1 for ASCII only, 2 for others, 0 while nobody asked.
    ascii: Cell<u8>,
    units: OnceCell<Box<[u16]>>,
    /// Its key, when it was one before.
    key: Cell<u32>,
}

/// Where halves of pairs are put: U+D800 becomes U+10D800.
const LONE: u32 = 0x10_0000;

/// A unit that is no character by itself, as a character.
fn lone(u: u16) -> char {
    char::from_u32(LONE + u as u32).unwrap_or('\u{FFFD}')
}

fn is_lone(c: char) -> bool {
    (LONE + 0xD800..LONE + 0xE000).contains(&(c as u32))
}

impl std::ops::Deref for Str {
    type Target = str;
    fn deref(&self) -> &str {
        if let Some(f) = self.0.flat.get() {
            return f;
        }
        self.0.flat.get_or_init(|| {
            let mut out: Vec<&str> = Vec::new();
            let hold = self.0.parts.borrow();
            let mut all = String::with_capacity(self.0.bytes);
            // From the end: ropes grow at theirs.
            let mut todo: Vec<Str> = hold.iter().flat_map(|(a, b)| [a.clone(), b.clone()]).collect();
            let mut flat: Vec<Str> = Vec::new();
            while let Some(s) = todo.pop() {
                let parts = if s.0.flat.get().is_some() { None } else { s.0.parts.borrow().clone() };
                match parts {
                    Some((a, b)) => todo.extend([a, b]),
                    None => flat.push(s),
                }
            }
            out.extend(flat.iter().rev().map(|s| &**s));
            for s in out {
                all.push_str(s);
            }
            all.into()
        });
        *self.0.parts.borrow_mut() = None;
        self.0.flat.get().map_or("", |s| s)
    }
}

impl From<&str> for Str {
    fn from(s: &str) -> Str {
        Str::own(s.into())
    }
}

impl From<String> for Str {
    fn from(s: String) -> Str {
        Str::own(s.into())
    }
}

impl std::fmt::Debug for Str {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", &**self)
    }
}

impl std::fmt::Display for Str {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}

impl PartialEq for Str {
    fn eq(&self, o: &Str) -> bool {
        Rc::ptr_eq(&self.0, &o.0) || self.0.bytes == o.0.bytes && **self == **o
    }
}

impl Str {
    fn own(s: Box<str>) -> Str {
        let bytes = s.len();
        Str(Rc::new(Text { flat: OnceCell::from(s), parts: RefCell::new(None), bytes, depth: 0, ascii: Cell::new(0), units: OnceCell::new(), key: Cell::new(0) }))
    }

    pub fn bytes(&self) -> usize {
        self.0.bytes
    }

    pub fn is_ascii(&self) -> bool {
        if self.0.ascii.get() == 0 {
            let a = str::is_ascii(self);
            self.0.ascii.set(if a { 1 } else { 2 });
        }
        self.0.ascii.get() == 1
    }

    pub fn units(&self) -> &[u16] {
        self.0.units.get_or_init(|| {
            let mut v = Vec::with_capacity(self.bytes());
            for c in self.chars() {
                if is_lone(c) {
                    v.push((c as u32 - LONE) as u16);
                } else {
                    v.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                }
            }
            v.into()
        })
    }

    /// How many units it has.
    pub fn len16(&self) -> usize {
        if self.is_ascii() { self.0.bytes } else { self.units().len() }
    }

    pub fn unit(&self, i: usize) -> Option<u16> {
        if self.is_ascii() { self.as_bytes().get(i).map(|b| *b as u16) } else { self.units().get(i).copied() }
    }

    /// The units from `a` to `b`.
    pub fn cut(&self, a: usize, b: usize) -> Str {
        let n = self.len16();
        let (a, b) = (a.min(n), b.min(n));
        if a >= b {
            return key::EMPTY.text();
        }
        if a == 0 && b == n {
            return self.clone();
        }
        if self.is_ascii() {
            if b - a == 1 {
                return one(self.as_bytes()[a]);
            }
            return (&self[a..b]).into();
        }
        Str::from_units(&self.units()[a..b])
    }

    pub fn from_units(u: &[u16]) -> Str {
        char::decode_utf16(u.iter().copied()).map(|r| r.unwrap_or_else(|e| lone(e.unpaired_surrogate()))).collect::<String>().into()
    }

    /// Both, one after the other.
    pub fn join(&self, o: &Str) -> Str {
        let n = self.0.bytes + o.0.bytes;
        if self.0.bytes == 0 {
            return o.clone();
        }
        if o.0.bytes == 0 {
            return self.clone();
        }
        // Two halves become a pair.
        if !o.0.flat.get().is_none_or(|s| s.is_ascii()) && o.chars().next().is_some_and(is_lone) && self.chars().next_back().is_some_and(is_lone) {
            return Str::from_units(&[self.units(), o.units()].concat());
        }
        if n < 256 {
            let mut s = String::with_capacity(n);
            s.push_str(self);
            s.push_str(o);
            return s.into();
        }
        let depth = self.0.depth.max(o.0.depth) + 1;
        if depth > 2000 {
            // Not too deep: they are let go one within the other.
            let _ = (&**self, &**o);
        }
        let depth = if depth > 2000 { 1 } else { depth };
        Str(Rc::new(Text { flat: OnceCell::new(), parts: RefCell::new(Some((self.clone(), o.clone()))), bytes: n, depth, ascii: Cell::new(0), units: OnceCell::new(), key: Cell::new(0) }))
    }

    /// Without halves of pairs, for the world outside.
    pub fn whole(&self) -> String {
        if self.is_ascii() { self.to_string() } else { self.chars().map(|c| if is_lone(c) { '\u{FFFD}' } else { c }).collect() }
    }
}

/// Compares by units, as scripts do.
pub fn order(a: &Str, b: &Str) -> std::cmp::Ordering {
    if a.is_ascii() || b.is_ascii() { a.as_bytes().cmp(b.as_bytes()) } else { a.units().cmp(b.units()) }
}

thread_local! {
    static ONES: Vec<Str> = (0..128u8).map(|b| Str::from((b as char).to_string())).collect();
}

/// A text of one ASCII character.
pub fn one(b: u8) -> Str {
    ONES.with(|o| o[b as usize & 127].clone())
}

// ---------------------------------------------------------------------------
// Keys

/// The name of a property: a number, a word, or a symbol.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key(u32);

const INDEX: u32 = 1 << 31;

struct Word {
    text: Str,
    symbol: bool,
}

struct Words {
    list: Vec<Word>,
    find: HashMap<Box<str>, u32>,
}

macro_rules! words {
    ($($name:ident $text:expr,)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum Nr { $($name,)* }
        /// Keys that the program itself knows.
        pub mod key {
            use super::{Key, Nr};
            $(pub const $name: Key = Key(Nr::$name as u32);)*
            pub const FIRST: &[&str] = &[$($text,)*];
        }
    };
}

words! {
    EMPTY "", LENGTH "length", PROTOTYPE "prototype", CONSTRUCTOR "constructor", NAME "name", MESSAGE "message", STACK "stack", CAUSE "cause", ERRORS "errors",
    TO_STRING "toString", VALUE_OF "valueOf", TO_JSON "toJSON", VALUE "value", DONE "done", NEXT "next", RETURN "return", THROW "throw", GET "get", SET "set", HAS "has",
    WRITABLE "writable", ENUMERABLE "enumerable", CONFIGURABLE "configurable", PROTO "__proto__", ARGUMENTS "arguments", CALLEE "callee", INDEX_ "index", INPUT "input", GROUPS "groups",
    LAST_INDEX "lastIndex", THEN "then", JOIN "join", DEFAULT "default", RAW "raw", THIS "this", NEW_TARGET "new.target", HOME "%home", FN "%fn", UNDEFINED "undefined", EVAL "eval",
    DELETE_PROPERTY "deleteProperty", OWN_KEYS "ownKeys", DEFINE_PROPERTY "defineProperty", GET_OWN "getOwnPropertyDescriptor", GET_PROTO "getPrototypeOf", SET_PROTO "setPrototypeOf", APPLY "apply", CONSTRUCT "construct", ADD "add", RESOLVE "resolve", EXEC "exec",
    K_BREAK "break", K_CASE "case", K_CATCH "catch", K_CLASS "class", K_CONST "const", K_CONTINUE "continue", K_DEBUGGER "debugger", K_DELETE "delete", K_DO "do", K_ELSE "else", K_EXPORT "export", K_EXTENDS "extends",
    K_FALSE "false", K_FINALLY "finally", K_FOR "for", K_FUNCTION "function", K_IF "if", K_IMPORT "import", K_IN "in", K_INSTANCEOF "instanceof", K_NEW "new", K_NULL "null", K_SUPER "super", K_SWITCH "switch",
    K_TRUE "true", K_TRY "try", K_TYPEOF "typeof", K_VAR "var", K_VOID "void", K_WHILE "while", K_WITH "with", K_LET "let", K_STATIC "static", K_YIELD "yield", K_AWAIT "await", K_ASYNC "async", K_OF "of", K_AS "as", K_FROM "from", K_META "meta", K_TARGET "target", K_ENUM "enum",
}

/// The symbols that the language itself uses, after the words.
const SYMBOLS: [&str; 13] = ["iterator", "asyncIterator", "hasInstance", "toPrimitive", "toStringTag", "species", "isConcatSpreadable", "unscopables", "match", "matchAll", "replace", "search", "split"];

pub const ITERATOR: Key = Key(key::FIRST.len() as u32);
pub const ASYNC_ITERATOR: Key = Key(key::FIRST.len() as u32 + 1);
pub const HAS_INSTANCE: Key = Key(key::FIRST.len() as u32 + 2);
pub const TO_PRIMITIVE: Key = Key(key::FIRST.len() as u32 + 3);
pub const TO_STRING_TAG: Key = Key(key::FIRST.len() as u32 + 4);
pub const SPECIES: Key = Key(key::FIRST.len() as u32 + 5);
pub const CONCAT_SPREADABLE: Key = Key(key::FIRST.len() as u32 + 6);
pub const UNSCOPABLES: Key = Key(key::FIRST.len() as u32 + 7);

/// The symbols of the language, by name.
pub fn known_symbols() -> impl Iterator<Item = (&'static str, Key)> {
    SYMBOLS.iter().enumerate().map(|(i, n)| (*n, Key((key::FIRST.len() + i) as u32)))
}

thread_local! {
    static WORDS: RefCell<Words> = RefCell::new({
        let mut w = Words { list: Vec::new(), find: HashMap::new() };
        for (i, t) in key::FIRST.iter().enumerate() {
            let text = Str::from(*t);
            text.0.key.set(i as u32 + 1);
            w.list.push(Word { text, symbol: false });
            w.find.insert((*t).into(), i as u32);
        }
        for t in SYMBOLS {
            w.list.push(Word { text: format!("Symbol.{t}").into(), symbol: true });
        }
        w
    });
}

/// The number that a key such as `12` is.
fn index_of(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    if b.is_empty() || b.len() > 10 || !b[0].is_ascii_digit() || b[0] == b'0' && b.len() > 1 || !b.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok().filter(|v| *v < INDEX - 1)
}

impl Key {
    pub fn index(i: u32) -> Key {
        if i < INDEX - 1 { Key(i | INDEX) } else { Key::from(&*i.to_string()) }
    }

    pub fn as_index(self) -> Option<usize> {
        (self.0 & INDEX != 0).then_some((self.0 & !INDEX) as usize)
    }

    pub fn of(s: &Str) -> Key {
        match s.0.key.get() {
            0 => {
                let k = match index_of(s) {
                    Some(i) => Key(i | INDEX),
                    None => WORDS.with_borrow_mut(|w| match w.find.get(&**s) {
                        Some(i) => Key(*i),
                        None => {
                            let i = w.list.len() as u32;
                            w.find.insert((&**s).into(), i);
                            w.list.push(Word { text: s.clone(), symbol: false });
                            Key(i)
                        }
                    }),
                };
                s.0.key.set(k.0.wrapping_add(1));
                k
            }
            k => Key(k.wrapping_sub(1)),
        }
    }

    /// A new symbol.
    pub fn symbol(name: &str) -> Key {
        WORDS.with_borrow_mut(|w| {
            w.list.push(Word { text: name.into(), symbol: true });
            Key(w.list.len() as u32 - 1)
        })
    }

    pub fn is_symbol(self) -> bool {
        self.0 & INDEX == 0 && WORDS.with_borrow(|w| w.list.get(self.0 as usize).is_some_and(|w| w.symbol))
    }

    /// The text of a word or a number; what a symbol is called.
    pub fn text(self) -> Str {
        match self.as_index() {
            Some(i) => i.to_string().into(),
            None => WORDS.with_borrow(|w| w.list[self.0 as usize].text.clone()),
        }
    }

    pub fn value(self) -> Value {
        if self.is_symbol() { Value::Sym(self) } else { Value::Str(self.text()) }
    }

    pub(super) fn raw(self) -> u32 {
        self.0
    }
}

impl From<&str> for Key {
    fn from(s: &str) -> Key {
        if let Some(i) = index_of(s) {
            return Key(i | INDEX);
        }
        if let Some(i) = WORDS.with_borrow(|w| w.find.get(s).copied()) {
            return Key(i);
        }
        Key::of(&s.into())
    }
}

// ---------------------------------------------------------------------------
// Values

pub type ObjRc = Rc<RefCell<Obj>>;

#[derive(Clone, Default)]
pub enum Value {
    #[default]
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(Str),
    Sym(Key),
    BigInt(Rc<BigInt>),
    Obj(ObjRc),
    /// Nothing: a gap in an array, a variable before its declaration.
    Hole,
    /// What reads and what writes a property.
    Pair(Rc<(Value, Value)>),
    /// A variable that functions share.
    Cell(Rc<RefCell<Value>>),
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_str())
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Value {
        Value::Num(v)
    }
}

impl From<usize> for Value {
    fn from(v: usize) -> Value {
        Value::Num(v as f64)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Value {
        Value::Bool(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Value {
        Value::Str(v.into())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Value {
        Value::Str(v.into())
    }
}

impl From<Str> for Value {
    fn from(v: Str) -> Value {
        Value::Str(v)
    }
}

impl From<ObjRc> for Value {
    fn from(v: ObjRc) -> Value {
        Value::Obj(v)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Value {
        v.map_or(Value::Null, |v| v.into())
    }
}

/// A number as scripts write it.
pub fn number_text(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n == n.trunc() && n.abs() < 1e15 {
        return (n as i64).to_string();
    }
    if n.abs() >= 1e21 || n.abs() < 1e-6 {
        let e = format!("{n:e}");
        let (m, x) = e.split_once('e').unwrap_or((&e, "0"));
        return if x.starts_with('-') { format!("{m}e{x}") } else { format!("{m}e+{x}") };
    }
    format!("{n}")
}

/// The number that a text is, or NaN.
pub fn text_number(s: &str) -> f64 {
    let t = s.trim_matches(is_space);
    if t.is_empty() {
        return 0.0;
    }
    if let Some(r) = t.as_bytes().get(1).and_then(|c| match c {
        b'x' | b'X' => Some(16),
        b'o' | b'O' => Some(8),
        b'b' | b'B' => Some(2),
        _ => None,
    }).filter(|_| t.starts_with('0')) {
        return t.get(2..).and_then(|d| BigInt::from_digits(d, r)).map_or(f64::NAN, |v| v.to_f64());
    }
    match t {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')) => t.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// What scripts take for white space.
pub fn is_space(c: char) -> bool {
    matches!(c, '\t'..='\r' | ' ' | '\u{A0}' | '\u{FEFF}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}')
}

/// The whole number that bits are taken from.
pub fn int32(v: f64) -> i32 {
    let i = v as i32;
    if i as f64 == v {
        return i;
    }
    if !v.is_finite() {
        return 0;
    }
    let m = v.trunc().rem_euclid(4294967296.0);
    m as u32 as i32
}

impl Value {
    pub fn str(s: &str) -> Value {
        s.into()
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undef | Value::Null)
    }

    pub fn is_undef(&self) -> bool {
        matches!(self, Value::Undef)
    }

    pub fn as_obj(&self) -> Option<&ObjRc> {
        if let Value::Obj(o) = self { Some(o) } else { None }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Undef | Value::Null | Value::Hole => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::BigInt(b) => !b.is_zero(),
            Value::Str(s) => s.bytes() != 0,
            _ => true,
        }
    }

    pub fn is_callable(&self) -> bool {
        self.as_obj().is_some_and(|o| o.borrow().is_callable())
    }

    pub fn type_of(&self) -> &'static str {
        match self {
            Value::Undef | Value::Hole => "undefined",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Sym(_) => "symbol",
            Value::BigInt(_) => "bigint",
            v if v.is_callable() => "function",
            _ => "object",
        }
    }

    /// As a number, without asking objects.
    pub fn to_num(&self) -> f64 {
        match self {
            Value::Null => 0.0,
            Value::Bool(b) => *b as i32 as f64,
            Value::Num(n) => *n,
            Value::BigInt(b) => b.to_f64(),
            Value::Str(s) => text_number(s),
            Value::Obj(o) => match &o.borrow().kind {
                Kind::Date(t) => *t,
                Kind::Boxed(v) => v.to_num(),
                Kind::Array(a) if a.is_empty() => 0.0,
                Kind::Array(a) if a.len() == 1 => a[0].to_num(),
                _ => f64::NAN,
            },
            _ => f64::NAN,
        }
    }

    /// As text, without asking objects: for messages, and for what is no
    /// object.
    pub fn text(&self) -> Str {
        match self {
            Value::Undef | Value::Hole => key::UNDEFINED.text(),
            Value::Null => key::K_NULL.text(),
            Value::Bool(b) => if *b { key::K_TRUE } else { key::K_FALSE }.text(),
            Value::Num(n) if *n >= 0.0 && *n < 10.0 && *n == n.trunc() => one(b'0' + *n as u8),
            Value::Num(n) => number_text(*n).into(),
            Value::BigInt(b) => b.to_string_radix(10).into(),
            Value::Str(s) => s.clone(),
            Value::Sym(k) => format!("Symbol({})", k.text()).into(),
            Value::Obj(o) => describe(o).into(),
            Value::Pair(_) | Value::Cell(_) => "?".into(),
        }
    }

    pub fn to_str(&self) -> String {
        self.text().to_string()
    }
}

/// An object as a message shows it.
fn describe(o: &ObjRc) -> String {
    let Ok(b) = o.try_borrow() else { return "[object Object]".into() };
    let own = |k: Key| {
        let mut at = Some(o.clone());
        while let Some(o) = at {
            let b = o.borrow();
            if let Some((_, v)) = b.props.get(k) {
                return Some(v.text());
            }
            let next = b.proto.clone();
            drop(b);
            at = next;
        }
        None
    };
    match &b.kind {
        Kind::Array(a) => a.iter().take(100).map(|v| if v.is_nullish() { String::new() } else { v.to_str() }).collect::<Vec<_>>().join(","),
        Kind::Boxed(v) => v.to_str(),
        Kind::Date(t) => crate::js::date::to_string(*t),
        Kind::RegExp(r) => format!("/{}/{}", r.source, r.flags()),
        Kind::Error => {
            drop(b);
            let (name, m) = (own(key::NAME).unwrap_or("Error".into()), own(key::MESSAGE).unwrap_or("".into()));
            if m.is_empty() { name.to_string() } else { format!("{name}: {m}") }
        }
        _ if b.is_callable() => {
            drop(b);
            format!("function {}", own(key::NAME).unwrap_or("".into()))
        }
        _ => format!("[object {}]", b.class),
    }
}

pub fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Undef, Value::Undef) | (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Obj(x), Value::Obj(y)) => Rc::ptr_eq(x, y),
        (Value::Sym(x), Value::Sym(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        _ => false,
    }
}

/// As `Object.is`.
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.is_nan() && y.is_nan() || x == y && x.is_sign_negative() == y.is_sign_negative(),
        _ => strict_eq(a, b),
    }
}

/// As `includes` and maps compare.
pub fn same_zero(a: &Value, b: &Value) -> bool {
    matches!((a, b), (Value::Num(x), Value::Num(y)) if x.is_nan() && y.is_nan()) || strict_eq(a, b)
}

// ---------------------------------------------------------------------------
// Maps

#[derive(Clone, PartialEq, Eq, Hash)]
enum MapKey {
    Other(u8),
    Num(u64),
    Str(Box<str>),
    Sym(Key),
    Big(BigInt),
    Obj(usize),
}

fn map_key(v: &Value) -> MapKey {
    match v {
        Value::Undef => MapKey::Other(0),
        Value::Null => MapKey::Other(1),
        Value::Bool(b) => MapKey::Other(2 + *b as u8),
        Value::Num(n) => MapKey::Num(if n.is_nan() { f64::NAN.to_bits() } else if *n == 0.0 { 0 } else { n.to_bits() }),
        Value::Str(s) => MapKey::Str((&**s).into()),
        Value::Sym(k) => MapKey::Sym(*k),
        Value::BigInt(b) => MapKey::Big((**b).clone()),
        Value::Obj(o) => MapKey::Obj(Rc::as_ptr(o) as *const u8 as usize),
        _ => MapKey::Other(9),
    }
}

/// A map or a set, in the order in which its entries came.
#[derive(Default)]
pub struct MapData {
    /// Those that were taken out are [`Value::Hole`].
    pub list: Vec<(Value, Value)>,
    find: HashMap<MapKey, usize>,
}

impl MapData {
    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.find.get(&map_key(k)).map(|i| &self.list[*i].1)
    }

    pub fn has(&self, k: &Value) -> bool {
        self.find.contains_key(&map_key(k))
    }

    pub fn set(&mut self, k: Value, v: Value) {
        let k = if matches!(k, Value::Num(0.0)) { Value::Num(0.0) } else { k };
        match self.find.entry(map_key(&k)) {
            std::collections::hash_map::Entry::Occupied(e) => self.list[*e.get()].1 = v,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(self.list.len());
                self.list.push((k, v));
            }
        }
    }

    pub fn delete(&mut self, k: &Value) -> bool {
        self.find.remove(&map_key(k)).map(|i| self.list[i] = (Value::Hole, Value::Undef)).is_some()
    }

    pub fn len(&self) -> usize {
        self.find.len()
    }

    pub fn is_empty(&self) -> bool {
        self.find.is_empty()
    }

    pub fn clear(&mut self) {
        // Those who go through it are past the end then.
        self.list.iter_mut().for_each(|e| *e = (Value::Hole, Value::Undef));
        self.find.clear();
    }

    pub fn live(&self) -> impl Iterator<Item = &(Value, Value)> {
        self.list.iter().filter(|e| !matches!(e.0, Value::Hole))
    }
}

// ---------------------------------------------------------------------------
// Properties

#[derive(Default)]
pub struct KeyHash(u64);

impl Hasher for KeyHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, b: &[u8]) {
        for b in b {
            self.write_u32(*b as u32);
        }
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0 ^ v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 ^= self.0 >> 29;
    }
}

/// A property may be written, is listed, may be changed or taken out.
pub const WRITE: u8 = 1;
pub const LIST: u8 = 2;
pub const CHANGE: u8 = 4;
/// All of it.
pub const OPEN: u8 = 7;
/// As those of the language are: not listed.
pub const QUIET: u8 = WRITE | CHANGE;

/// Properties in the order in which they came.
#[derive(Default)]
pub struct Props {
    list: Vec<(Key, u8, Value)>,
    /// Where each is, when there are many.
    find: Option<Box<HashMap<Key, u32, BuildHasherDefault<KeyHash>>>>,
    gone: u32,
}

const NONE: Key = Key(u32::MAX);
const FEW: usize = 8;

impl Props {
    #[inline]
    pub fn at(&self, k: Key) -> Option<usize> {
        match &self.find {
            None => self.list.iter().position(|p| p.0 == k),
            Some(f) => f.get(&k).map(|i| *i as usize),
        }
    }

    #[inline]
    pub fn get(&self, k: Key) -> Option<(u8, &Value)> {
        self.at(k).map(|i| (self.list[i].1, &self.list[i].2))
    }

    pub fn slot(&mut self, i: usize) -> (&mut u8, &mut Value) {
        let p = &mut self.list[i];
        (&mut p.1, &mut p.2)
    }

    /// Adds one that is not there, or changes it.
    pub fn put(&mut self, k: Key, flags: u8, v: Value) {
        match self.at(k) {
            Some(i) => (self.list[i].1, self.list[i].2) = (flags, v),
            None => self.push(k, flags, v),
        }
    }

    pub fn push(&mut self, k: Key, flags: u8, v: Value) {
        if let Some(f) = &mut self.find {
            f.insert(k, self.list.len() as u32);
        } else if self.list.len() == FEW {
            let mut f: Box<HashMap<_, _, _>> = Box::default();
            f.extend(self.list.iter().enumerate().filter(|p| p.1 .0 != NONE).map(|(i, p)| (p.0, i as u32)));
            f.insert(k, FEW as u32);
            self.find = Some(f);
        }
        self.list.push((k, flags, v));
    }

    pub fn remove(&mut self, k: Key) -> Option<Value> {
        let i = self.at(k)?;
        if self.find.is_none() {
            return Some(self.list.remove(i).2);
        }
        let v = std::mem::take(&mut self.list[i].2);
        self.list[i].0 = NONE;
        self.gone += 1;
        if let Some(f) = &mut self.find {
            f.remove(&k);
        }
        if self.gone as usize > self.list.len() / 2 {
            self.list.retain(|p| p.0 != NONE);
            self.gone = 0;
            self.find = None;
            if self.list.len() > FEW {
                let mut f: Box<HashMap<_, _, _>> = Box::default();
                f.extend(self.list.iter().enumerate().map(|(i, p)| (p.0, i as u32)));
                self.find = Some(f);
            }
        }
        Some(v)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Key, u8, &Value)> {
        self.list.iter().filter(|p| p.0 != NONE).map(|p| (p.0, p.1, &p.2))
    }

    pub fn len(&self) -> usize {
        self.list.len() - self.gone as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn each(&mut self, mut f: impl FnMut(&mut u8, &Value)) {
        self.list.iter_mut().filter(|p| p.0 != NONE).for_each(|p| f(&mut p.1, &p.2));
    }
}

// ---------------------------------------------------------------------------
// Objects

/// What a function of the program is given: `this` and the arguments.
pub type NativeFn = dyn Fn(&mut super::Interp, &Value, &[Value]) -> Result<Value, Value>;

/// Objects whose properties the program makes up when it is asked.
pub trait Host {
    fn get(&self, it: &mut super::Interp, this: &Value, k: Key) -> Result<Option<Value>, Value>;
    /// Whether it took the value.
    fn set(&self, _: &mut super::Interp, _this: &Value, _: Key, _: &Value) -> Result<bool, Value> {
        Ok(false)
    }
    fn delete(&self, _: &mut super::Interp, _: Key) -> bool {
        false
    }
    fn keys(&self, _: &mut super::Interp) -> Vec<Key> {
        Vec::new()
    }
}

pub enum State {
    Waiting,
    Done(Value),
    Failed(Value),
}

/// What happens when a promise is settled.
pub enum Then {
    /// Functions for both cases, and what is told their result.
    Call(Value, Value, Option<ObjRc>),
    /// An asynchronous function goes on.
    Go(ObjRc),
}

pub struct Promise {
    pub state: State,
    pub then: Vec<Then>,
    pub heard: bool,
}

/// What a loop goes through without calling anything.
pub enum Walk {
    Array(Value, usize, Part),
    Map(ObjRc, usize, Part),
    Text(Str, usize),
    List(std::vec::IntoIter<Value>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Keys,
    Values,
    Both,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Elem {
    I8,
    U8,
    Clamped,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
    I64,
    U64,
}

impl Elem {
    pub fn size(self) -> usize {
        match self {
            Elem::I8 | Elem::U8 | Elem::Clamped => 1,
            Elem::I16 | Elem::U16 => 2,
            Elem::I32 | Elem::U32 | Elem::F32 => 4,
            Elem::F64 | Elem::I64 | Elem::U64 => 8,
        }
    }

    pub fn read(self, b: &[u8]) -> Value {
        macro_rules! get {
            ($t:ty) => {
                Value::Num(<$t>::from_le_bytes(b[..size_of::<$t>()].try_into().unwrap_or_default()) as f64)
            };
        }
        match self {
            Elem::I8 => get!(i8),
            Elem::U8 | Elem::Clamped => get!(u8),
            Elem::I16 => get!(i16),
            Elem::U16 => get!(u16),
            Elem::I32 => get!(i32),
            Elem::U32 => get!(u32),
            Elem::F32 => get!(f32),
            Elem::F64 => get!(f64),
            Elem::I64 => Value::BigInt(Rc::new(BigInt::from_i64(i64::from_le_bytes(b[..8].try_into().unwrap_or_default())))),
            Elem::U64 => {
                let v = u64::from_le_bytes(b[..8].try_into().unwrap_or_default());
                Value::BigInt(Rc::new(BigInt::from_digits(&v.to_string(), 10).unwrap_or_else(BigInt::zero)))
            }
        }
    }

    pub fn write(self, b: &mut [u8], v: &Value) {
        let n = if let Value::BigInt(_) = v { 0.0 } else { v.to_num() };
        match self {
            Elem::I8 | Elem::U8 => b[0] = int32(n) as u8,
            Elem::Clamped => b[0] = if n.is_nan() { 0 } else { n.clamp(0.0, 255.0).round_ties_even() as u8 },
            Elem::I16 | Elem::U16 => b[..2].copy_from_slice(&(int32(n) as u16).to_le_bytes()),
            Elem::I32 | Elem::U32 => b[..4].copy_from_slice(&int32(n).to_le_bytes()),
            Elem::F32 => b[..4].copy_from_slice(&(n as f32).to_le_bytes()),
            Elem::F64 => b[..8].copy_from_slice(&n.to_le_bytes()),
            Elem::I64 | Elem::U64 => {
                let v = if let Value::BigInt(v) = v { v.as_uint_n(64).unwrap_or_default().to_string_radix(10).parse::<u64>().unwrap_or(0) } else { 0 };
                b[..8].copy_from_slice(&v.to_le_bytes());
            }
        }
    }
}

pub type Buffer = Rc<RefCell<Vec<u8>>>;

pub enum Kind {
    Plain,
    Array(Vec<Value>),
    Func(Rc<super::vm::Closure>),
    Native(Rc<NativeFn>),
    Error,
    RegExp(Rc<Regex>),
    /// Milliseconds since 1970, or NaN.
    Date(f64),
    Map(MapData),
    Set(MapData),
    Promise(Promise),
    /// A generator or an asynchronous function that waits.
    Frame(Option<Box<super::vm::Frame>>),
    Walk(Walk),
    /// A number, a text and so on as an object.
    Boxed(Value),
    Buffer(Buffer),
    /// A buffer, where it begins, how many elements.
    Typed(Buffer, usize, usize, Elem),
    View(Buffer, usize, usize),
    Proxy(ObjRc, ObjRc),
    Host(Rc<dyn Host>),
    /// What the program itself keeps in an object.
    Own(Rc<dyn std::any::Any>),
}

pub struct Obj {
    pub props: Props,
    pub proto: Option<ObjRc>,
    pub kind: Kind,
    /// What it is called without a tag of its own.
    pub class: &'static str,
    /// Takes no more properties.
    pub closed: bool,
    /// The elements of an array may not be changed.
    pub frozen: bool,
    /// The name and the length of a function are not made yet.
    pub lazy: bool,
}

impl Obj {
    pub fn is_callable(&self) -> bool {
        match &self.kind {
            Kind::Func(_) | Kind::Native(_) => true,
            Kind::Proxy(t, _) => t.borrow().is_callable(),
            _ => false,
        }
    }
}

thread_local! {
    /// Below this address of the stack objects are not taken apart at once:
    /// long chains of them would use it up.
    static LOW: Cell<usize> = const { Cell::new(0) };
    static LATER: RefCell<Vec<(Kind, Props, Option<ObjRc>)>> = const { RefCell::new(Vec::new()) };
}

impl Drop for Obj {
    fn drop(&mut self) {
        let here = 0u8;
        if (std::ptr::from_ref(&here) as usize) < LOW.get() {
            let all = (std::mem::replace(&mut self.kind, Kind::Plain), std::mem::take(&mut self.props), self.proto.take());
            LATER.with_borrow_mut(|l| l.push(all));
        }
    }
}

/// Says from where on that is so, and what it was.
pub fn put_off(low: usize) -> usize {
    LOW.replace(low)
}

/// Takes apart what was put off.
pub fn drop_later() {
    loop {
        let l = LATER.with_borrow_mut(std::mem::take);
        if l.is_empty() {
            return;
        }
        drop(l);
    }
}

/// The objects of the machines of this thread. They hold each other in
/// circles, which counting never frees; so the last machine to go empties
/// them all.
struct Made {
    machines: usize,
    objs: Vec<Weak<RefCell<Obj>>>,
    /// How many there are when those that are gone are next left out.
    sweep: usize,
}

thread_local! {
    static MADE: RefCell<Made> = const { RefCell::new(Made { machines: 0, objs: Vec::new(), sweep: 0 }) };
}

/// Says that there is a machine.
pub struct Alive;

impl Alive {
    pub fn new() -> Alive {
        MADE.with_borrow_mut(|m| m.machines += 1);
        Alive
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        let objs = MADE.with_borrow_mut(|m| {
            m.machines -= 1;
            if m.machines == 0 { std::mem::take(&mut m.objs) } else { Vec::new() }
        });
        // All are emptied before anything in them goes: long chains are no
        // deep recursion then.
        let held: Vec<Obj> = objs.iter().filter_map(Weak::upgrade).filter_map(|o| o.try_borrow_mut().ok().map(|mut o| std::mem::replace(&mut *o, blank(Kind::Plain, "Object")))).collect();
        drop(held);
    }
}

fn blank(kind: Kind, class: &'static str) -> Obj {
    Obj { props: Props::default(), proto: None, kind, class, closed: false, frozen: false, lazy: false }
}

pub fn make(kind: Kind, class: &'static str, proto: Option<ObjRc>) -> ObjRc {
    let mut o = blank(kind, class);
    o.proto = proto;
    let o = Rc::new(RefCell::new(o));
    MADE.with_borrow_mut(|m| {
        if m.objs.len() >= m.sweep {
            m.objs.retain(|w| w.strong_count() > 0);
            m.sweep = (m.objs.len() * 2).max(1 << 16);
        }
        m.objs.push(Rc::downgrade(&o));
    });
    o
}
