//! Regular expressions with ECMAScript (ES2018) syntax: alternation, greedy
//! and lazy quantifiers, character classes and escapes, anchors, word
//! boundaries, capturing / non-capturing / named groups, lookahead and
//! lookbehind, numbered and named backreferences, `\u{…}` and Unicode
//! property escapes (`\p{…}`); flags `d`, `g`, `i`, `m`, `s`, `u`, `v`, `y`.
//! A backtracking matcher with a step budget (pathological patterns fail
//! instead of hanging).

use std::cell::Cell;

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
    /// `\p{…}` (true) / `\P{…}` (false).
    Prop(UProp, bool),
}

/// A Unicode property for `\p{…}`: general categories, binary properties
/// and scripts (by code point ranges).
#[derive(Debug, Clone, Copy, PartialEq)]
enum UProp {
    Any,
    Ascii,
    AsciiHex,
    Alphabetic,
    Letter,
    Upper,
    Lower,
    OtherLetter,
    Mark,
    Number,
    Decimal,
    OtherNumber,
    Punct,
    Symbol,
    Separator,
    SpaceSep,
    Control,
    WhiteSpace,
    Emoji,
    Script(&'static [(u32, u32)]),
}

#[derive(Debug, Clone)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class(Vec<ClassItem>, bool),
    Start,
    End,
    WordBoundary(bool),
    Group(Box<Node>, Option<usize>),
    Look(Box<Node>, bool),
    /// Lookbehind: the inner pattern must end here.
    LookBehind(Box<Node>, bool),
    BackRef(usize),
    /// `\k<name>`, resolved to a BackRef after parsing.
    NamedRef(String),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: usize, max: usize, greedy: bool },
}

#[derive(Debug, Clone)]
pub struct Regex {
    node: Node,
    /// Number of capture groups (excluding group 0).
    pub groups: usize,
    pub source: String,
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub sticky: bool,
    pub has_indices: bool,
    /// Named groups: (name, group number), in pattern order.
    pub names: Vec<(String, usize)>,
}

pub type Captures = Vec<Option<(usize, usize)>>;

const MAX_STEPS: u64 = 2_000_000;

struct Parser<'a> {
    c: &'a [char],
    p: usize,
    groups: usize,
    unicode: bool,
    names: Vec<(String, usize)>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.c.get(self.p).copied()
    }

    fn alt(&mut self) -> Result<Node, String> {
        let mut alts = vec![self.concat()?];
        while self.peek() == Some('|') {
            self.p += 1;
            alts.push(self.concat()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) })
    }

    fn concat(&mut self) -> Result<Node, String> {
        let mut v = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            v.push(self.quantifier(atom)?);
        }
        Ok(match v.len() {
            0 => Node::Empty,
            1 => v.pop().unwrap(),
            _ => Node::Concat(v),
        })
    }

    fn number(&mut self) -> Option<usize> {
        let s = self.p;
        while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            self.p += 1;
        }
        if s == self.p {
            return None;
        }
        self.c[s..self.p].iter().collect::<String>().parse().ok()
    }

    fn quantifier(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.p += 1;
                (0, usize::MAX)
            }
            Some('+') => {
                self.p += 1;
                (1, usize::MAX)
            }
            Some('?') => {
                self.p += 1;
                (0, 1)
            }
            Some('{') => {
                let save = self.p;
                self.p += 1;
                match self.number() {
                    Some(n) => {
                        let m = if self.peek() == Some(',') {
                            self.p += 1;
                            self.number().unwrap_or(usize::MAX)
                        } else {
                            n
                        };
                        if self.peek() != Some('}') {
                            self.p = save;
                            return Ok(atom);
                        }
                        self.p += 1;
                        if m < n {
                            return Err("numbers out of order in {} quantifier".into());
                        }
                        (n, m)
                    }
                    None => {
                        self.p = save;
                        return Ok(atom);
                    }
                }
            }
            _ => return Ok(atom),
        };
        if matches!(atom, Node::Start | Node::End | Node::WordBoundary(_)) {
            return Err("nothing to repeat".into());
        }
        let greedy = if self.peek() == Some('?') {
            self.p += 1;
            false
        } else {
            true
        };
        Ok(Node::Repeat { node: Box::new(atom), min, max, greedy })
    }

    fn atom(&mut self) -> Result<Node, String> {
        let c = self.peek().ok_or("unexpected end of pattern")?;
        self.p += 1;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '(' => {
                let rest = &self.c[self.p..];
                let node = if rest.starts_with(&['?', ':']) {
                    self.p += 2;
                    Node::Group(Box::new(self.alt()?), None)
                } else if rest.starts_with(&['?', '=']) || rest.starts_with(&['?', '!']) {
                    let pos = self.c[self.p + 1] == '=';
                    self.p += 2;
                    Node::Look(Box::new(self.alt()?), pos)
                } else if rest.starts_with(&['?', '<', '=']) || rest.starts_with(&['?', '<', '!']) {
                    let pos = self.c[self.p + 2] == '=';
                    self.p += 3;
                    Node::LookBehind(Box::new(self.alt()?), pos)
                } else if rest.starts_with(&['?', '<']) {
                    self.p += 2;
                    let name = self.group_name()?;
                    if self.names.iter().any(|(n, _)| *n == name) {
                        return Err(format!("duplicate capture group name {name}"));
                    }
                    self.groups += 1;
                    let idx = self.groups;
                    self.names.push((name, idx));
                    Node::Group(Box::new(self.alt()?), Some(idx))
                } else if rest.starts_with(&['?']) {
                    return Err("invalid group".into());
                } else {
                    self.groups += 1;
                    let idx = self.groups;
                    Node::Group(Box::new(self.alt()?), Some(idx))
                };
                if self.peek() != Some(')') {
                    return Err("missing )".into());
                }
                self.p += 1;
                node
            }
            ')' => return Err("unmatched )".into()),
            '[' => self.class()?,
            '\\' => self.escape(false)?,
            '*' | '+' | '?' => return Err("nothing to repeat".into()),
            c => Node::Char(c),
        })
    }

    /// An escape after `\`; inside a class `\b` is a backspace.
    fn escape(&mut self, in_class: bool) -> Result<Node, String> {
        let c = self.peek().ok_or("\\ at end of pattern")?;
        self.p += 1;
        let cls = |it: ClassItem| Node::Class(vec![it], false);
        Ok(match c {
            'd' => cls(ClassItem::Digit(true)),
            'D' => cls(ClassItem::Digit(false)),
            'w' => cls(ClassItem::Word(true)),
            'W' => cls(ClassItem::Word(false)),
            's' => cls(ClassItem::Space(true)),
            'S' => cls(ClassItem::Space(false)),
            'b' if in_class => Node::Char('\u{8}'),
            'b' => Node::WordBoundary(true),
            'B' => Node::WordBoundary(false),
            'n' => Node::Char('\n'),
            'r' => Node::Char('\r'),
            't' => Node::Char('\t'),
            'f' => Node::Char('\u{c}'),
            'v' => Node::Char('\u{b}'),
            '0' => Node::Char('\0'),
            'c' => {
                let l = self.peek().unwrap_or('@');
                self.p += 1;
                Node::Char(char::from_u32(l as u32 % 32).unwrap_or('\0'))
            }
            'u' if self.unicode && self.peek() == Some('{') => {
                let end = self.c[self.p..].iter().position(|&x| x == '}').ok_or("invalid Unicode escape")?;
                let h: String = self.c[self.p + 1..self.p + end].iter().collect();
                let ch = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).ok_or("invalid Unicode escape")?;
                self.p += end + 1;
                Node::Char(ch)
            }
            'p' | 'P' if self.unicode => {
                if self.peek() != Some('{') {
                    return Err("invalid property name".into());
                }
                let end = self.c[self.p..].iter().position(|&x| x == '}').ok_or("invalid property name")?;
                let name: String = self.c[self.p + 1..self.p + end].iter().collect();
                self.p += end + 1;
                Node::Class(vec![ClassItem::Prop(uprop(&name).ok_or_else(|| format!("invalid property name {name}"))?, c == 'p')], false)
            }
            'k' if self.peek() == Some('<') && (self.unicode || !self.names.is_empty() || self.c.windows(2).any(|w| w == ['(', '?'])) => {
                self.p += 1;
                Node::NamedRef(self.group_name()?)
            }
            'x' | 'u' => {
                let n = if c == 'x' { 2 } else { 4 };
                let h: String = self.c.get(self.p..self.p + n).map(|s| s.iter().collect()).unwrap_or_default();
                match u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                    Some(ch) if h.len() == n => {
                        self.p += n;
                        Node::Char(ch)
                    }
                    _ => Node::Char(c),
                }
            }
            '1'..='9' if !in_class => {
                self.p -= 1;
                Node::BackRef(self.number().unwrap_or(0))
            }
            c => Node::Char(c),
        })
    }

    /// A group name up to and including the closing `>`.
    fn group_name(&mut self) -> Result<String, String> {
        let end = self.c[self.p..].iter().position(|&x| x == '>').ok_or("invalid capture group name")?;
        let name: String = self.c[self.p..self.p + end].iter().collect();
        let mut cs = name.chars();
        let ok = cs.next().is_some_and(|f| f.is_alphabetic() || f == '_' || f == '$') && cs.all(|x| x.is_alphanumeric() || x == '_' || x == '$');
        if !ok {
            return Err("invalid capture group name".into());
        }
        self.p += end + 1;
        Ok(name)
    }

    fn class(&mut self) -> Result<Node, String> {
        let neg = if self.peek() == Some('^') {
            self.p += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.peek().ok_or("missing ]")?;
            if c == ']' && !first {
                self.p += 1;
                break;
            }
            if c == ']' && first {
                // "[]" matches nothing, "[^]" anything.
                self.p += 1;
                return Ok(Node::Class(vec![], neg));
            }
            first = false;
            self.p += 1;
            let lo = if c == '\\' {
                match self.escape(true)? {
                    Node::Char(ch) => ch,
                    Node::Class(mut v, _) => {
                        items.append(&mut v);
                        continue;
                    }
                    _ => continue,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.c.get(self.p + 1).map(|&n| n != ']').unwrap_or(false) {
                self.p += 1;
                let h = self.peek().unwrap();
                self.p += 1;
                let hi = if h == '\\' {
                    match self.escape(true)? {
                        Node::Char(ch) => ch,
                        Node::Class(mut v, _) => {
                            items.push(ClassItem::Range(lo, lo));
                            items.push(ClassItem::Range('-', '-'));
                            items.append(&mut v);
                            continue;
                        }
                        _ => h,
                    }
                } else {
                    h
                };
                if hi < lo {
                    return Err("range out of order in character class".into());
                }
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(ClassItem::Range(lo, lo));
            }
        }
        Ok(Node::Class(items, neg))
    }
}

/// The property of a `\p{…}` name (General_Category values, binary
/// properties, `Script=` / `sc=` / `scx=` names).
fn uprop(name: &str) -> Option<UProp> {
    let (key, val) = match name.split_once('=') {
        Some((k, v)) => (Some(k), v),
        None => (None, name),
    };
    match key {
        Some("Script" | "sc" | "Script_Extensions" | "scx") => return script(val).map(UProp::Script),
        Some("General_Category" | "gc") | None => {}
        _ => return None,
    }
    Some(match val {
        "Any" => UProp::Any,
        "ASCII" => UProp::Ascii,
        "ASCII_Hex_Digit" | "AHex" => UProp::AsciiHex,
        "Alphabetic" | "Alpha" => UProp::Alphabetic,
        "L" | "Letter" => UProp::Letter,
        "Lu" | "Uppercase_Letter" | "Uppercase" | "Upper" => UProp::Upper,
        "Ll" | "Lowercase_Letter" | "Lowercase" | "Lower" => UProp::Lower,
        "Lo" | "Other_Letter" | "Lm" | "Modifier_Letter" | "Lt" | "Titlecase_Letter" => UProp::OtherLetter,
        "M" | "Mark" | "Combining_Mark" | "Mn" | "Nonspacing_Mark" | "Mc" | "Spacing_Mark" | "Me" | "Enclosing_Mark" => UProp::Mark,
        "N" | "Number" => UProp::Number,
        "Nd" | "Decimal_Number" | "digit" => UProp::Decimal,
        "No" | "Other_Number" | "Nl" | "Letter_Number" => UProp::OtherNumber,
        "P" | "Punctuation" | "punct" | "Pc" | "Pd" | "Ps" | "Pe" | "Pi" | "Pf" | "Po" | "Connector_Punctuation" | "Dash_Punctuation" | "Open_Punctuation" | "Close_Punctuation" | "Initial_Punctuation" | "Final_Punctuation" | "Other_Punctuation" => UProp::Punct,
        "S" | "Symbol" | "Sm" | "Sc" | "Sk" | "So" | "Math_Symbol" | "Currency_Symbol" | "Modifier_Symbol" | "Other_Symbol" => UProp::Symbol,
        "Z" | "Separator" | "Zl" | "Zp" | "Line_Separator" | "Paragraph_Separator" => UProp::Separator,
        "Zs" | "Space_Separator" => UProp::SpaceSep,
        "C" | "Other" | "Cc" | "Control" | "cntrl" => UProp::Control,
        "White_Space" | "space" => UProp::WhiteSpace,
        "Emoji" | "Emoji_Presentation" | "Extended_Pictographic" => UProp::Emoji,
        _ => return script(val).map(UProp::Script),
    })
}

/// Code point ranges of the common scripts.
fn script(name: &str) -> Option<&'static [(u32, u32)]> {
    Some(match name {
        "Latin" | "Latn" => &[(0x41, 0x5a), (0x61, 0x7a), (0xaa, 0xaa), (0xba, 0xba), (0xc0, 0xd6), (0xd8, 0xf6), (0xf8, 0x2b8), (0x2e0, 0x2e4), (0x1d00, 0x1d25), (0x1d2c, 0x1d5c), (0x1d62, 0x1d65), (0x1d6b, 0x1d77), (0x1d79, 0x1dbe), (0x1e00, 0x1eff), (0x2071, 0x2071), (0x207f, 0x207f), (0x2090, 0x209c), (0x212a, 0x212b), (0x2132, 0x2132), (0x214e, 0x214e), (0x2160, 0x2188), (0x2c60, 0x2c7f), (0xa722, 0xa787), (0xa78b, 0xa7ff), (0xab30, 0xab5a), (0xab5c, 0xab64), (0xfb00, 0xfb06), (0xff21, 0xff3a), (0xff41, 0xff5a)],
        "Greek" | "Grek" => &[(0x370, 0x373), (0x375, 0x377), (0x37a, 0x37d), (0x37f, 0x37f), (0x384, 0x384), (0x386, 0x386), (0x388, 0x3e1), (0x3f0, 0x3ff), (0x1d26, 0x1d2a), (0x1f00, 0x1ffe), (0x2126, 0x2126), (0x10140, 0x1018e)],
        "Cyrillic" | "Cyrl" => &[(0x400, 0x52f), (0x1c80, 0x1c88), (0x1d2b, 0x1d2b), (0x1d78, 0x1d78), (0x2de0, 0x2dff), (0xa640, 0xa69f), (0xfe2e, 0xfe2f)],
        "Armenian" | "Armn" => &[(0x531, 0x556), (0x559, 0x58a), (0x58d, 0x58f), (0xfb13, 0xfb17)],
        "Hebrew" | "Hebr" => &[(0x591, 0x5c7), (0x5d0, 0x5ea), (0x5ef, 0x5f4), (0xfb1d, 0xfb4f)],
        "Arabic" | "Arab" => &[(0x600, 0x604), (0x606, 0x60b), (0x60d, 0x61a), (0x61c, 0x61e), (0x620, 0x63f), (0x641, 0x64a), (0x656, 0x66f), (0x671, 0x6dc), (0x6de, 0x6ff), (0x750, 0x77f), (0x8a0, 0x8ff), (0xfb50, 0xfdff), (0xfe70, 0xfefc), (0x1ee00, 0x1eeff)],
        "Devanagari" | "Deva" => &[(0x900, 0x950), (0x955, 0x963), (0x966, 0x97f), (0xa8e0, 0xa8ff)],
        "Bengali" | "Beng" => &[(0x980, 0x9fe)],
        "Thai" => &[(0xe01, 0xe3a), (0xe40, 0xe5b)],
        "Georgian" | "Geor" => &[(0x10a0, 0x10ff), (0x1c90, 0x1cbf), (0x2d00, 0x2d2d)],
        "Hangul" | "Hang" => &[(0x1100, 0x11ff), (0x302e, 0x302f), (0x3131, 0x318e), (0x3200, 0x321e), (0x3260, 0x327e), (0xa960, 0xa97c), (0xac00, 0xd7a3), (0xd7b0, 0xd7fb), (0xffa0, 0xffdc)],
        "Hiragana" | "Hira" => &[(0x3041, 0x3096), (0x309d, 0x309f), (0x1b001, 0x1b11f), (0x1f200, 0x1f200)],
        "Katakana" | "Kana" => &[(0x30a1, 0x30fa), (0x30fd, 0x30ff), (0x31f0, 0x31ff), (0x32d0, 0x32fe), (0x3300, 0x3357), (0xff66, 0xff6f), (0xff71, 0xff9d), (0x1b000, 0x1b000)],
        "Han" | "Hani" => &[(0x2e80, 0x2e99), (0x2e9b, 0x2ef3), (0x2f00, 0x2fd5), (0x3005, 0x3005), (0x3007, 0x3007), (0x3021, 0x3029), (0x3038, 0x303b), (0x3400, 0x4dbf), (0x4e00, 0x9fff), (0xf900, 0xfa6d), (0xfa70, 0xfad9), (0x20000, 0x2fa1f), (0x30000, 0x323af)],
        "Ethiopic" | "Ethi" => &[(0x1200, 0x139f), (0x2d80, 0x2dde), (0xab01, 0xab2e)],
        "Tamil" | "Taml" => &[(0xb82, 0xbfa)],
        "Gujarati" | "Gujr" => &[(0xa81, 0xaff)],
        "Gurmukhi" | "Guru" => &[(0xa01, 0xa76)],
        "Common" | "Zyyy" => &[(0x0, 0x40), (0x5b, 0x60), (0x7b, 0xa9), (0xab, 0xb9), (0xbb, 0xbf), (0xd7, 0xd7), (0xf7, 0xf7), (0x2000, 0x206f), (0x20a0, 0x20c0), (0x2100, 0x2125), (0x2190, 0x2bff), (0x3000, 0x3004), (0xfe30, 0xfe4f), (0xff01, 0xff20), (0x1f000, 0x1faff)],
        _ => return None,
    })
}

fn in_ranges(c: char, r: &[(u32, u32)]) -> bool {
    let c = c as u32;
    r.iter().any(|&(a, b)| a <= c && c <= b)
}

const PUNCT_RANGES: &[(u32, u32)] = &[(0xa1, 0xa1), (0xa7, 0xa7), (0xab, 0xab), (0xb6, 0xb7), (0xbb, 0xbb), (0xbf, 0xbf), (0x37e, 0x37e), (0x387, 0x387), (0x55a, 0x55f), (0x589, 0x58a), (0x5be, 0x5be), (0x5c0, 0x5c0), (0x5c3, 0x5c3), (0x5c6, 0x5c6), (0x5f3, 0x5f4), (0x609, 0x60a), (0x60c, 0x60d), (0x61b, 0x61f), (0x66a, 0x66d), (0x6d4, 0x6d4), (0x964, 0x965), (0x970, 0x970), (0xe4f, 0xe4f), (0xe5a, 0xe5b), (0x10fb, 0x10fb), (0x1360, 0x1368), (0x2010, 0x2027), (0x2030, 0x2043), (0x2045, 0x2051), (0x2053, 0x205e), (0x207d, 0x207e), (0x208d, 0x208e), (0x2308, 0x230b), (0x2329, 0x232a), (0x2768, 0x2775), (0x27c5, 0x27c6), (0x27e6, 0x27ef), (0x2983, 0x2998), (0x29d8, 0x29db), (0x29fc, 0x29fd), (0x2e00, 0x2e2e), (0x2e30, 0x2e4f), (0x3001, 0x3003), (0x3008, 0x3011), (0x3014, 0x301f), (0x3030, 0x3030), (0x303d, 0x303d), (0x30a0, 0x30a0), (0x30fb, 0x30fb), (0xfe10, 0xfe19), (0xfe30, 0xfe52), (0xfe54, 0xfe61), (0xfe63, 0xfe63), (0xfe68, 0xfe68), (0xfe6a, 0xfe6b), (0xff01, 0xff03), (0xff05, 0xff0a), (0xff0c, 0xff0f), (0xff1a, 0xff1b), (0xff1f, 0xff20), (0xff3b, 0xff3d), (0xff3f, 0xff3f), (0xff5b, 0xff5b), (0xff5d, 0xff5d), (0xff5f, 0xff65)];
const SYMBOL_RANGES: &[(u32, u32)] = &[(0xa2, 0xa6), (0xa8, 0xa9), (0xac, 0xac), (0xae, 0xb1), (0xb4, 0xb4), (0xb8, 0xb8), (0xd7, 0xd7), (0xf7, 0xf7), (0x2c2, 0x2c5), (0x2d2, 0x2df), (0x2e5, 0x2eb), (0x2ed, 0x2ed), (0x2ef, 0x2ff), (0x375, 0x375), (0x384, 0x385), (0x3f6, 0x3f6), (0x482, 0x482), (0x58d, 0x58f), (0x606, 0x608), (0x60b, 0x60b), (0x60e, 0x60f), (0x6de, 0x6de), (0x6e9, 0x6e9), (0xe3f, 0xe3f), (0x2044, 0x2044), (0x2052, 0x2052), (0x207a, 0x207c), (0x208a, 0x208c), (0x20a0, 0x20c0), (0x2100, 0x2101), (0x2103, 0x2106), (0x2108, 0x2109), (0x2114, 0x2114), (0x2116, 0x2118), (0x211e, 0x2123), (0x2125, 0x2125), (0x2127, 0x2127), (0x2129, 0x2129), (0x212e, 0x212e), (0x213a, 0x213b), (0x2140, 0x2144), (0x214a, 0x214d), (0x214f, 0x214f), (0x218a, 0x218b), (0x2190, 0x2307), (0x230c, 0x2328), (0x232b, 0x2426), (0x2440, 0x244a), (0x249c, 0x24e9), (0x2500, 0x2767), (0x2794, 0x27c4), (0x27c7, 0x27e5), (0x27f0, 0x2982), (0x2999, 0x29d7), (0x29dc, 0x29fb), (0x29fe, 0x2b73), (0x2b76, 0x2bff), (0x2ce5, 0x2cea), (0x2e80, 0x2ef3), (0x2f00, 0x2fd5), (0x2ff0, 0x2fff), (0x3004, 0x3004), (0x3012, 0x3013), (0x3020, 0x3020), (0x3036, 0x3037), (0x303e, 0x303f), (0x309b, 0x309c), (0x3190, 0x3191), (0x3196, 0x319f), (0x31c0, 0x31e3), (0x3200, 0x321e), (0x322a, 0x3247), (0x3250, 0x3250), (0x3260, 0x327f), (0x328a, 0x32b0), (0x32c0, 0x33ff), (0x4dc0, 0x4dff), (0xa490, 0xa4c6), (0xa700, 0xa716), (0xa720, 0xa721), (0xa789, 0xa78a), (0xfb29, 0xfb29), (0xfdfc, 0xfdfd), (0xfe62, 0xfe62), (0xfe64, 0xfe66), (0xfe69, 0xfe69), (0xff04, 0xff04), (0xff0b, 0xff0b), (0xff1c, 0xff1e), (0xff3e, 0xff3e), (0xff40, 0xff40), (0xff5c, 0xff5c), (0xff5e, 0xff5e), (0xffe0, 0xffe6), (0xffe8, 0xffee), (0xfffc, 0xfffd), (0x1d000, 0x1d245), (0x1d300, 0x1d356), (0x1f000, 0x1faff)];
const MARK_RANGES: &[(u32, u32)] = &[(0x300, 0x36f), (0x483, 0x489), (0x591, 0x5bd), (0x5bf, 0x5bf), (0x5c1, 0x5c2), (0x5c4, 0x5c5), (0x5c7, 0x5c7), (0x610, 0x61a), (0x64b, 0x65f), (0x670, 0x670), (0x6d6, 0x6dc), (0x6df, 0x6e4), (0x6e7, 0x6e8), (0x6ea, 0x6ed), (0x900, 0x903), (0x93a, 0x93c), (0x93e, 0x94f), (0x951, 0x957), (0x962, 0x963), (0x981, 0x983), (0x9bc, 0x9bc), (0x9be, 0x9cd), (0xe31, 0xe31), (0xe34, 0xe3a), (0xe47, 0xe4e), (0x1ab0, 0x1aff), (0x1dc0, 0x1dff), (0x20d0, 0x20f0), (0x302a, 0x302f), (0x3099, 0x309a), (0xfe00, 0xfe0f), (0xfe20, 0xfe2f), (0xe0100, 0xe01ef)];
const EMOJI_RANGES: &[(u32, u32)] = &[(0x23, 0x23), (0x2a, 0x2a), (0x30, 0x39), (0xa9, 0xa9), (0xae, 0xae), (0x203c, 0x203c), (0x2049, 0x2049), (0x2122, 0x2122), (0x2139, 0x2139), (0x2194, 0x21aa), (0x231a, 0x23ff), (0x24c2, 0x24c2), (0x25aa, 0x25fe), (0x2600, 0x27bf), (0x2934, 0x2935), (0x2b05, 0x2b55), (0x3030, 0x3030), (0x303d, 0x303d), (0x3297, 0x3299), (0x1f000, 0x1faff)];
const OTHER_NUMBER_RANGES: &[(u32, u32)] = &[(0xb2, 0xb3), (0xb9, 0xb9), (0xbc, 0xbe), (0x9f4, 0x9f9), (0xbf0, 0xbf2), (0x1369, 0x137c), (0x16ee, 0x16f0), (0x17f0, 0x17f9), (0x2070, 0x2079), (0x2080, 0x2089), (0x2150, 0x2189), (0x2460, 0x249b), (0x24ea, 0x24ff), (0x2776, 0x2793), (0x2cfd, 0x2cfd), (0x3007, 0x3007), (0x3021, 0x3029), (0x3038, 0x303a), (0x3192, 0x3195), (0x3220, 0x3229), (0x3248, 0x324f), (0x3251, 0x325f), (0x3280, 0x3289), (0x32b1, 0x32bf), (0x10107, 0x10133), (0x10140, 0x10178), (0x1f100, 0x1f10c)];

fn has_prop(p: UProp, c: char) -> bool {
    match p {
        UProp::Any => true,
        UProp::Ascii => c.is_ascii(),
        UProp::AsciiHex => c.is_ascii_hexdigit(),
        UProp::Alphabetic => c.is_alphabetic(),
        UProp::Letter => c.is_alphabetic() && !in_ranges(c, MARK_RANGES) && !in_ranges(c, OTHER_NUMBER_RANGES),
        UProp::Upper => c.is_uppercase(),
        UProp::Lower => c.is_lowercase(),
        UProp::OtherLetter => has_prop(UProp::Letter, c) && !c.is_uppercase() && !c.is_lowercase(),
        UProp::Mark => in_ranges(c, MARK_RANGES),
        UProp::Number => c.is_numeric(),
        UProp::Decimal => c.is_numeric() && !in_ranges(c, OTHER_NUMBER_RANGES),
        UProp::OtherNumber => c.is_numeric() && in_ranges(c, OTHER_NUMBER_RANGES),
        UProp::Punct => (c.is_ascii_punctuation() && !"$+<=>^`|~".contains(c)) || in_ranges(c, PUNCT_RANGES),
        UProp::Symbol => "$+<=>^`|~".contains(c) || in_ranges(c, SYMBOL_RANGES),
        UProp::Separator => c == '\u{2028}' || c == '\u{2029}' || has_prop(UProp::SpaceSep, c),
        UProp::SpaceSep => matches!(c, ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'),
        UProp::Control => c.is_control(),
        UProp::WhiteSpace => c.is_whitespace(),
        UProp::Emoji => in_ranges(c, EMOJI_RANGES),
        UProp::Script(r) => in_ranges(c, r),
    }
}

/// Replaces `\k<name>` nodes by numbered backreferences.
fn resolve_names(n: &mut Node, names: &[(String, usize)]) -> Result<(), String> {
    match n {
        Node::NamedRef(name) => match names.iter().find(|(x, _)| x == name) {
            Some((_, i)) => *n = Node::BackRef(*i),
            None => return Err(format!("invalid named reference {name}")),
        },
        Node::Group(inner, _) | Node::Look(inner, _) | Node::LookBehind(inner, _) => resolve_names(inner, names)?,
        Node::Repeat { node, .. } => resolve_names(node, names)?,
        Node::Concat(v) | Node::Alt(v) => {
            for x in v {
                resolve_names(x, names)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn fold(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

struct Matcher<'a> {
    re: &'a Regex,
    s: &'a [char],
    steps: Cell<u64>,
}

type Cont<'k> = &'k mut dyn FnMut(usize, &mut Captures) -> bool;

impl Matcher<'_> {
    fn class_has(&self, items: &[ClassItem], c: char) -> bool {
        items.iter().any(|it| match it {
            ClassItem::Range(a, b) => {
                (*a..=*b).contains(&c) || (self.re.ignore_case && {
                    let f = fold(c);
                    let u = c.to_uppercase().next().unwrap_or(c);
                    (*a..=*b).contains(&f) || (*a..=*b).contains(&u)
                })
            }
            ClassItem::Digit(p) => c.is_ascii_digit() == *p,
            ClassItem::Word(p) => is_word(c) == *p,
            ClassItem::Space(p) => is_space(c) == *p,
            ClassItem::Prop(u, p) => (has_prop(*u, c) || (self.re.ignore_case && (has_prop(*u, fold(c)) || has_prop(*u, c.to_uppercase().next().unwrap_or(c))))) == *p,
        })
    }

    fn m(&self, n: &Node, i: usize, caps: &mut Captures, k: Cont<'_>) -> bool {
        let st = self.steps.get() + 1;
        self.steps.set(st);
        if st > MAX_STEPS {
            return false;
        }
        let s = self.s;
        match n {
            Node::Empty => k(i, caps),
            Node::Char(c) => {
                if i < s.len() && (s[i] == *c || (self.re.ignore_case && fold(s[i]) == fold(*c))) {
                    k(i + 1, caps)
                } else {
                    false
                }
            }
            Node::Any => i < s.len() && (self.re.dot_all || !matches!(s[i], '\n' | '\r' | '\u{2028}' | '\u{2029}')) && k(i + 1, caps),
            Node::Class(items, neg) => i < s.len() && self.class_has(items, s[i]) != *neg && k(i + 1, caps),
            Node::Start => (i == 0 || (self.re.multiline && matches!(s[i - 1], '\n' | '\r'))) && k(i, caps),
            Node::End => (i == s.len() || (self.re.multiline && matches!(s[i], '\n' | '\r'))) && k(i, caps),
            Node::WordBoundary(want) => {
                let a = i > 0 && is_word(s[i - 1]);
                let b = i < s.len() && is_word(s[i]);
                ((a != b) == *want) && k(i, caps)
            }
            Node::Group(inner, idx) => match idx {
                None => self.m(inner, i, caps, k),
                Some(g) => {
                    let g = *g;
                    self.m(inner, i, caps, &mut |j, c: &mut Captures| {
                        let prev = c[g];
                        c[g] = Some((i, j));
                        if k(j, c) {
                            true
                        } else {
                            c[g] = prev;
                            false
                        }
                    })
                }
            },
            Node::Look(inner, positive) => {
                let mut tmp = caps.clone();
                let found = self.m(inner, i, &mut tmp, &mut |_, _| true);
                if found != *positive {
                    return false;
                }
                if *positive {
                    let saved = caps.clone();
                    *caps = tmp;
                    if k(i, caps) {
                        return true;
                    }
                    *caps = saved;
                    false
                } else {
                    k(i, caps)
                }
            }
            Node::LookBehind(inner, positive) => {
                // Some start j <= i from which the inner pattern ends at i
                // (nearest first, as a backward match would find it).
                let mut tmp = caps.clone();
                let mut found = false;
                for j in (0..=i).rev() {
                    let mut t = caps.clone();
                    if self.m(inner, j, &mut t, &mut |e, _| e == i) {
                        tmp = t;
                        found = true;
                        break;
                    }
                }
                if found != *positive {
                    return false;
                }
                if *positive {
                    let saved = caps.clone();
                    *caps = tmp;
                    if k(i, caps) {
                        return true;
                    }
                    *caps = saved;
                    false
                } else {
                    k(i, caps)
                }
            }
            Node::NamedRef(_) => false,
            Node::BackRef(g) => match caps.get(*g).copied().flatten() {
                Some((a, b)) => {
                    let len = b - a;
                    if i + len > s.len() {
                        return false;
                    }
                    let same = (0..len).all(|t| {
                        let (x, y) = (s[a + t], s[i + t]);
                        x == y || (self.re.ignore_case && fold(x) == fold(y))
                    });
                    same && k(i + len, caps)
                }
                None => k(i, caps),
            },
            Node::Concat(v) => self.seq(v, 0, i, caps, k),
            Node::Alt(v) => {
                for a in v {
                    if self.m(a, i, caps, k) {
                        return true;
                    }
                }
                false
            }
            Node::Repeat { node, min, max, greedy } => self.rep(node, *min, *max, *greedy, 0, i, caps, k),
        }
    }

    fn seq(&self, v: &[Node], idx: usize, i: usize, caps: &mut Captures, k: Cont<'_>) -> bool {
        if idx == v.len() {
            return k(i, caps);
        }
        self.m(&v[idx], i, caps, &mut |j, c: &mut Captures| self.seq(v, idx + 1, j, c, k))
    }

    #[allow(clippy::too_many_arguments)]
    fn rep(&self, n: &Node, min: usize, max: usize, greedy: bool, count: usize, i: usize, caps: &mut Captures, k: Cont<'_>) -> bool {
        let more = |caps: &mut Captures, k: Cont<'_>| -> bool {
            if count >= max {
                return false;
            }
            self.m(n, i, caps, &mut |j, c: &mut Captures| {
                // An empty iteration past the minimum cannot make progress.
                if j == i && count >= min {
                    return false;
                }
                self.rep(n, min, max, greedy, count + 1, j, c, k)
            })
        };
        if count < min {
            return more(caps, k);
        }
        if greedy {
            more(caps, k) || k(i, caps)
        } else {
            k(i, caps) || more(caps, k)
        }
    }
}

impl Regex {
    pub fn new(pattern: &str, flags: &str) -> Result<Regex, String> {
        for (i, f) in flags.chars().enumerate() {
            if !"dgimsuvy".contains(f) || flags.chars().skip(i + 1).any(|x| x == f) {
                return Err(format!("invalid regular expression flags {flags}"));
            }
        }
        let unicode = flags.contains('u') || flags.contains('v');
        let chars: Vec<char> = pattern.chars().collect();
        let mut p = Parser { c: &chars, p: 0, groups: 0, unicode, names: Vec::new() };
        let mut node = p.alt()?;
        if p.p < chars.len() {
            return Err("unmatched )".into());
        }
        resolve_names(&mut node, &p.names)?;
        Ok(Regex {
            node,
            groups: p.groups,
            source: pattern.to_string(),
            global: flags.contains('g'),
            ignore_case: flags.contains('i'),
            multiline: flags.contains('m'),
            dot_all: flags.contains('s'),
            unicode,
            sticky: flags.contains('y'),
            has_indices: flags.contains('d'),
            names: p.names,
        })
    }

    pub fn flags(&self) -> String {
        let mut f = String::new();
        for (on, c) in [(self.has_indices, 'd'), (self.global, 'g'), (self.ignore_case, 'i'), (self.multiline, 'm'), (self.dot_all, 's'), (self.unicode, 'u'), (self.sticky, 'y')] {
            if on {
                f.push(c);
            }
        }
        f
    }

    /// Finds the first match at or after `start`: captures (0 = whole match).
    pub fn exec_at(&self, s: &[char], start: usize) -> Option<Captures> {
        self.search(s, start, &mut 0)
    }

    fn search(&self, s: &[char], start: usize, steps: &mut u64) -> Option<Captures> {
        let m = Matcher { re: self, s, steps: Cell::new(0) };
        // A sticky expression only matches at `start`.
        let last = if self.sticky { start.min(s.len()) } else { s.len() };
        for i in start..=last {
            let mut caps: Captures = vec![None; self.groups + 1];
            let mut end = None;
            if m.m(&self.node, i, &mut caps, &mut |j, _| {
                end = Some(j);
                true
            }) {
                caps[0] = Some((i, end.unwrap()));
                return Some(caps);
            }
            *steps = m.steps.get();
            if *steps > MAX_STEPS {
                return None;
            }
        }
        None
    }

    pub fn is_match(&self, s: &str) -> bool {
        self.decide(s) == Some(true)
    }

    /// Whether there is a match, or `None` when the search was given up.
    pub fn decide(&self, s: &str) -> Option<bool> {
        let c: Vec<char> = s.chars().collect();
        let mut steps = 0;
        let found = self.search(&c, 0, &mut steps).is_some();
        (found || steps <= MAX_STEPS).then_some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(p: &str, f: &str, s: &str) -> Option<Vec<Option<String>>> {
        let re = Regex::new(p, f).unwrap();
        let c: Vec<char> = s.chars().collect();
        re.exec_at(&c, 0).map(|caps| caps.iter().map(|g| g.map(|(a, b)| c[a..b].iter().collect())).collect())
    }

    fn whole(p: &str, s: &str) -> Option<String> {
        find(p, "", s).map(|v| v[0].clone().unwrap())
    }

    #[test]
    fn basics() {
        assert_eq!(whole("a+b", "xaaab"), Some("aaab".into()));
        assert_eq!(whole("a+?", "aaa"), Some("a".into()));
        assert_eq!(whole("^\\d{3}-\\d{4}$", "555-1234"), Some("555-1234".into()));
        assert_eq!(whole("^\\d{3}-\\d{4}$", "555-12345"), None);
        assert_eq!(whole("[a-c]+", "xxbcaz"), Some("bca".into()));
        assert_eq!(whole("[^0-9 ]+", "12 ab3"), Some("ab".into()));
        assert_eq!(whole("colou?r", "the colour"), Some("colour".into()));
        assert_eq!(whole("\\bcat\\b", "concat cat"), Some("cat".into()));
        assert_eq!(whole("(a|ab)(c|bcd)(d*)", "abcd"), Some("abcd".into()));
        assert_eq!(find("(\\w+)@(\\w+)\\.com", "", "mail ali@example.com").unwrap(), vec![Some("ali@example.com".into()), Some("ali".into()), Some("example".into())]);
        assert_eq!(whole("(\\w)\\1", "abccd"), Some("cc".into()));
        assert_eq!(whole("\\d+(?=%)", "50 of 75%"), Some("75".into()));
        assert_eq!(whole("\\d+(?!%|\\d)", "75% 50"), Some("50".into()));
        assert_eq!(find("HELLO", "i", "say hello").map(|v| v[0].clone()), Some(Some("hello".into())));
        assert_eq!(whole("x*", "abc"), Some("".into()));
        assert_eq!(whole("(a*)*b", "aaab"), Some("aaab".into()));
        assert_eq!(find("^b", "m", "a\nb").map(|v| v[0].clone()), Some(Some("b".into())));
        assert_eq!(whole("a{2,3}", "aaaa"), Some("aaa".into()));
        assert_eq!(whole("a{,2}", "a{,2}"), Some("a{,2}".into()));
        assert!(Regex::new("(a", "").is_err());
        assert!(Regex::new("a)", "").is_err());
        // Catastrophic backtracking gives up instead of hanging.
        assert_eq!(whole("(a+)+b", &"a".repeat(40)), None);
    }

    #[test]
    fn es2018_features() {
        assert_eq!(find("(?<y>\\d{4})-(?<m>\\d\\d)", "", "on 2026-12").unwrap()[2], Some("12".into()));
        assert_eq!(Regex::new("(?<y>\\d{4})-(?<m>\\d\\d)", "").unwrap().names, vec![("y".to_string(), 1), ("m".to_string(), 2)]);
        assert_eq!(whole("(?<q>['\"]).*?\\k<q>", "say 'hi' now"), Some("'hi'".into()));
        assert_eq!(whole("(?<=\\$)\\d+", "cost $42"), Some("42".into()));
        assert_eq!(whole("(?<!\\$)\\b\\d+", "$42 17"), Some("17".into()));
        assert_eq!(find("a.b", "s", "a\nb").map(|v| v[0].clone()), Some(Some("a\nb".into())));
        assert_eq!(find("a.b", "", "a\nb"), None);
        assert_eq!(find("\\u{1F600}", "u", "x😀").map(|v| v[0].clone()), Some(Some("😀".into())));
        assert_eq!(find("\\p{Lu}+", "u", "abcDEFg").map(|v| v[0].clone()), Some(Some("DEF".into())));
        assert_eq!(find("\\p{Script=Cyrillic}+", "u", "abc привет").map(|v| v[0].clone()), Some(Some("привет".into())));
        assert_eq!(find("\\P{L}+", "u", "ab12cd").map(|v| v[0].clone()), Some(Some("12".into())));
        assert!(Regex::new("\\p{Nope}", "u").is_err());
        let y = Regex::new("b", "y").unwrap();
        let c: Vec<char> = "ab".chars().collect();
        assert!(y.exec_at(&c, 0).is_none());
        assert!(y.exec_at(&c, 1).is_some());
        assert_eq!(Regex::new("x", "yusgimd").unwrap().flags(), "dgimsuy");
        assert!(Regex::new("x", "gg").is_err());
    }
}
