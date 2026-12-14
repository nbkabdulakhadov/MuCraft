//! Regular expressions with ECMAScript (ES5) syntax: alternation, greedy and
//! lazy quantifiers, character classes and escapes, anchors, word
//! boundaries, capturing / non-capturing groups, lookahead and
//! backreferences; flags `g`, `i`, `m`. A backtracking matcher with a step
//! budget (pathological patterns fail instead of hanging).

use std::cell::Cell;

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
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
    BackRef(usize),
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
}

pub type Captures = Vec<Option<(usize, usize)>>;

const MAX_STEPS: u64 = 2_000_000;

struct Parser<'a> {
    c: &'a [char],
    p: usize,
    groups: usize,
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
                let node = if self.c[self.p..].starts_with(&['?', ':']) {
                    self.p += 2;
                    Node::Group(Box::new(self.alt()?), None)
                } else if self.c[self.p..].starts_with(&['?', '=']) || self.c[self.p..].starts_with(&['?', '!']) {
                    let pos = self.c[self.p + 1] == '=';
                    self.p += 2;
                    Node::Look(Box::new(self.alt()?), pos)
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
            Node::Any => i < s.len() && !matches!(s[i], '\n' | '\r' | '\u{2028}' | '\u{2029}') && k(i + 1, caps),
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
        for f in flags.chars() {
            if !"gim".contains(f) {
                return Err(format!("invalid regular expression flag {f}"));
            }
        }
        let chars: Vec<char> = pattern.chars().collect();
        let mut p = Parser { c: &chars, p: 0, groups: 0 };
        let node = p.alt()?;
        if p.p < chars.len() {
            return Err("unmatched )".into());
        }
        Ok(Regex {
            node,
            groups: p.groups,
            source: pattern.to_string(),
            global: flags.contains('g'),
            ignore_case: flags.contains('i'),
            multiline: flags.contains('m'),
        })
    }

    pub fn flags(&self) -> String {
        let mut f = String::new();
        if self.global {
            f.push('g');
        }
        if self.ignore_case {
            f.push('i');
        }
        if self.multiline {
            f.push('m');
        }
        f
    }

    /// Finds the first match at or after `start`: captures (0 = whole match).
    pub fn exec_at(&self, s: &[char], start: usize) -> Option<Captures> {
        let m = Matcher { re: self, s, steps: Cell::new(0) };
        for i in start..=s.len() {
            let mut caps: Captures = vec![None; self.groups + 1];
            let mut end = None;
            if m.m(&self.node, i, &mut caps, &mut |j, _| {
                end = Some(j);
                true
            }) {
                caps[0] = Some((i, end.unwrap()));
                return Some(caps);
            }
            if m.steps.get() > MAX_STEPS {
                return None;
            }
        }
        None
    }

    pub fn is_match(&self, s: &str) -> bool {
        let c: Vec<char> = s.chars().collect();
        self.exec_at(&c, 0).is_some()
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
}
