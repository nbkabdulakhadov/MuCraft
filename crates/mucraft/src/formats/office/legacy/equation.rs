//! Equations written out in words, as in eqn: `{a+b} over 2`, `x_i^2`,
//! `sum from {i=1} to n`. WordPerfect and Hangul have such languages.

use super::super::word::escape;

/// Words for signs; Greek letters are known by their names.
const SIGNS: &[(&str, &str)] = &[
    ("times", "×"), ("div", "÷"), ("divide", "÷"), ("cdot", "·"), ("cdots", "⋯"), ("ldots", "…"), ("vdots", "⋮"), ("ddots", "⋱"), ("dotsaxis", "⋯"), ("dotslow", "…"), ("dotsvert", "⋮"), ("dotsdiag", "⋱"),
    ("inf", "∞"), ("infinity", "∞"), ("partial", "∂"), ("grad", "∇"), ("nabla", "∇"), ("del", "∇"), ("prime", "′"), ("degree", "°"), ("deg", "°"), ("hbar", "ℏ"), ("ell", "ℓ"), ("re", "ℜ"), ("im", "ℑ"), ("angstrom", "Å"),
    ("le", "≤"), ("leq", "≤"), ("ge", "≥"), ("geq", "≥"), ("ne", "≠"), ("neq", "≠"), ("approx", "≈"), ("sim", "∼"), ("simeq", "≃"), ("cong", "≅"), ("equiv", "≡"), ("asymp", "≍"), ("propto", "∝"), ("plusminus", "±"), ("minusplus", "∓"), ("pm", "±"), ("mp", "∓"),
    ("in", "∈"), ("notin", "∉"), ("owns", "∋"), ("subset", "⊂"), ("supset", "⊃"), ("subseteq", "⊆"), ("supseteq", "⊇"), ("cup", "∪"), ("cap", "∩"), ("smallunion", "∪"), ("smallinter", "∩"), ("emptyset", "∅"), ("forall", "∀"), ("exist", "∃"), ("exists", "∃"), ("not", "¬"), ("lnot", "¬"),
    ("and", "∧"), ("or", "∨"), ("wedge", "∧"), ("vee", "∨"), ("oplus", "⊕"), ("ominus", "⊖"), ("otimes", "⊗"), ("odot", "⊙"), ("oslash", "⊘"), ("bot", "⊥"), ("top", "⊤"), ("perp", "⊥"), ("angle", "∠"), ("therefore", "∴"), ("because", "∵"), ("bullet", "•"), ("circ", "∘"), ("star", "⋆"), ("ast", "∗"), ("dagger", "†"), ("ddagger", "‡"),
    ("larrow", "←"), ("rarrow", "→"), ("uparrow", "↑"), ("downarrow", "↓"), ("lrarrow", "↔"), ("udarrow", "↕"), ("rarr", "→"), ("larr", "←"), ("drarrow", "⇒"), ("dlarrow", "⇐"), ("dlrarrow", "⇔"), ("mapsto", "↦"), ("triangle", "△"), ("parallel", "∥"), ("vert", "|"), ("line", "|"), ("langle", "⟨"), ("rangle", "⟩"), ("lbrace", "{"), ("rbrace", "}"), ("lceil", "⌈"), ("rceil", "⌉"), ("lfloor", "⌊"), ("rfloor", "⌋"), ("aleph", "ℵ"), ("imath", "ı"), ("jmath", "ȷ"), ("wp", "℘"),
];

const GREEK: &[(&str, char, char)] = &[
    ("alpha", 'α', 'Α'), ("beta", 'β', 'Β'), ("gamma", 'γ', 'Γ'), ("delta", 'δ', 'Δ'), ("epsilon", 'ε', 'Ε'), ("zeta", 'ζ', 'Ζ'), ("eta", 'η', 'Η'), ("theta", 'θ', 'Θ'), ("iota", 'ι', 'Ι'), ("kappa", 'κ', 'Κ'), ("lambda", 'λ', 'Λ'), ("mu", 'μ', 'Μ'), ("nu", 'ν', 'Ν'), ("xi", 'ξ', 'Ξ'), ("omicron", 'ο', 'Ο'), ("pi", 'π', 'Π'), ("rho", 'ρ', 'Ρ'), ("sigma", 'σ', 'Σ'), ("tau", 'τ', 'Τ'), ("upsilon", 'υ', 'Υ'), ("phi", 'φ', 'Φ'), ("chi", 'χ', 'Χ'), ("psi", 'ψ', 'Ψ'), ("omega", 'ω', 'Ω'),
    ("varepsilon", 'ɛ', 'Ε'), ("vartheta", 'ϑ', 'Θ'), ("varphi", 'ϕ', 'Φ'), ("varpi", 'ϖ', 'Π'), ("varrho", 'ϱ', 'Ρ'), ("varsigma", 'ς', 'Σ'),
];

/// Large operators: word, sign, and whether limits stand beside it.
const LARGE: &[(&str, char, bool)] = &[
    ("sum", '∑', false), ("prod", '∏', false), ("coprod", '∐', false), ("int", '∫', true), ("oint", '∮', true), ("dint", '∬', true), ("tint", '∭', true), ("odint", '∯', true), ("union", '⋃', false), ("bigcup", '⋃', false), ("inter", '⋂', false), ("bigcap", '⋂', false), ("bigvee", '⋁', false), ("bigwedge", '⋀', false), ("bigoplus", '⨁', false), ("bigotimes", '⨂', false),
];

const ACCENTS: &[(&str, char)] = &[("hat", '\u{302}'), ("widehat", '\u{302}'), ("check", '\u{30C}'), ("tilde", '\u{303}'), ("acute", '\u{301}'), ("grave", '\u{300}'), ("dot", '\u{307}'), ("ddot", '\u{308}'), ("dddot", '\u{20DB}'), ("vec", '\u{20D7}'), ("dyad", '\u{20E1}'), ("arch", '\u{311}'), ("bar", '\u{305}'), ("overline", '\u{305}')];

const FUNCTIONS: &[&str] = &["sin", "cos", "tan", "cot", "sec", "csc", "cosec", "sinh", "cosh", "tanh", "coth", "arcsin", "arccos", "arctan", "arc", "log", "ln", "lg", "exp", "max", "min", "sup", "inf", "lim", "det", "gcd", "mod", "dim", "ker", "arg", "deg", "hom", "if", "for"];

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    WordPerfect,
    Hangul,
}

struct Parser {
    tokens: Vec<String>,
    at: usize,
    lang: Language,
    /// Letters are upright.
    roman: bool,
    depth: u32,
}

fn tokens(t: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let c: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let from = i;
        i += 1;
        match c[from] {
            ' ' | '\n' | '\r' | '\t' => continue,
            '"' => {
                while i < c.len() && c[i] != '"' {
                    i += 1;
                }
                i = (i + 1).min(c.len());
            }
            '\\' if i < c.len() => {
                i += 1;
                while i < c.len() && c[i].is_ascii_alphabetic() && c[from + 1].is_ascii_alphabetic() {
                    i += 1;
                }
            }
            a if a.is_ascii_alphabetic() => {
                while i < c.len() && c[i].is_ascii_alphabetic() {
                    i += 1;
                }
            }
            a if a.is_ascii_digit() => {
                while i < c.len() && (c[i].is_ascii_digit() || matches!(c[i], '.' | ',') && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
                    i += 1;
                }
            }
            '<' | '>' | '!' | '+' | '-' | '=' => {
                let two: String = c[from..(from + 2).min(c.len())].iter().collect();
                if matches!(two.as_str(), "<=" | ">=" | "!=" | "+-" | "-+" | "->" | "<-" | "==" | "<<" | ">>") {
                    i += 1;
                }
            }
            _ => {}
        }
        v.push(c[from..i].iter().collect());
    }
    v
}

fn run(t: &str, roman: bool) -> String {
    let mut s = String::from("<r>");
    if roman {
        s.push_str("<rPr><sty val=\"p\"/></rPr>");
    }
    s.push_str("<t>");
    escape(&mut s, t);
    s.push_str("</t></r>");
    s
}

impl Parser {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.at).map(|s| s.as_str())
    }

    fn word(&self) -> String {
        self.peek().unwrap_or("").trim_start_matches('\\').to_ascii_lowercase()
    }

    fn take(&mut self, w: &str) -> bool {
        let is = self.word() == w;
        self.at += is as usize;
        is
    }

    /// Terms up to a closing brace or one of the words that end a group.
    fn row(&mut self) -> String {
        let mut parts: Vec<String> = Vec::new();
        while let Some(t) = self.peek() {
            if matches!(t, "}" | "#" | "&") || self.word() == "right" {
                break;
            }
            match self.word().as_str() {
                w @ ("over" | "atop") => {
                    self.at += 1;
                    let above = parts.pop().unwrap_or_default();
                    let below = self.term();
                    let bar = if w == "over" { "" } else { "<fPr><type val=\"noBar\"/></fPr>" };
                    parts.push(format!("<f>{bar}<num>{above}</num><den>{below}</den></f>"));
                }
                _ => {
                    let t = self.term();
                    parts.push(t);
                }
            }
        }
        parts.concat()
    }

    /// Something with its scripts.
    fn term(&mut self) -> String {
        self.depth += 1;
        if self.depth > 64 {
            self.at = self.tokens.len();
        }
        let word = self.word();
        let t = if let Some(l) = LARGE.iter().find(|l| l.0 == word) {
            self.at += 1;
            let (below, above) = self.limits();
            let beside = if l.2 { "subSup" } else { "undOvr" };
            let hide = |n: &str, s: &Option<String>| if s.is_none() { format!("<{n} val=\"1\"/>") } else { String::new() };
            let of = if self.peek().is_none_or(|t| matches!(t, "}" | "#" | "&" | ")" | "=")) { String::new() } else { self.term() };
            format!("<nary><naryPr><chr val=\"{}\"/><limLoc val=\"{beside}\"/>{}{}</naryPr><sub>{}</sub><sup>{}</sup><e>{of}</e></nary>", l.1, hide("subHide", &below), hide("supHide", &above), below.unwrap_or_default(), above.unwrap_or_default())
        } else {
            let base = self.factor();
            let (below, above) = self.limits();
            match (below, above) {
                (None, None) => base,
                (Some(b), None) if matches!(word.as_str(), "lim" | "max" | "min") => format!("<limLow><e>{base}</e><lim>{b}</lim></limLow>"),
                (Some(b), None) => format!("<sSub><e>{base}</e><sub>{b}</sub></sSub>"),
                (None, Some(a)) => format!("<sSup><e>{base}</e><sup>{a}</sup></sSup>"),
                (Some(b), Some(a)) => format!("<sSubSup><e>{base}</e><sub>{b}</sub><sup>{a}</sup></sSubSup>"),
            }
        };
        self.depth -= 1;
        t
    }

    fn limits(&mut self) -> (Option<String>, Option<String>) {
        let (mut below, mut above) = (None, None);
        loop {
            if self.peek() == Some("_") || matches!(self.word().as_str(), "from" | "sub") && below.is_none() {
                self.at += 1;
                below = Some(self.argument());
            } else if self.peek() == Some("^") || matches!(self.word().as_str(), "to" | "sup") && above.is_none() && (below.is_some() || self.word() == "sup") {
                self.at += 1;
                above = Some(self.argument());
            } else {
                return (below, above);
            }
        }
    }

    fn argument(&mut self) -> String {
        self.depth += 1;
        let t = if self.depth > 64 { String::new() } else { self.factor() };
        self.depth -= 1;
        t
    }

    fn group(&mut self) -> String {
        let t = self.row();
        if self.peek() == Some("}") {
            self.at += 1;
        }
        t
    }

    /// The rows of cells in braces.
    fn cells(&mut self) -> Vec<Vec<String>> {
        let mut rows = vec![Vec::new()];
        if self.peek() != Some("{") {
            return rows;
        }
        self.at += 1;
        loop {
            let t = self.row();
            rows.last_mut().unwrap().push(t);
            let end = self.peek().map(|s| s.to_string());
            self.at += 1;
            match end.as_deref() {
                Some("#") => rows.push(Vec::new()),
                Some("&") => {}
                _ => return rows,
            }
        }
    }

    fn matrix(&mut self, fences: Option<(&str, &str)>) -> String {
        let m: String = self.cells().iter().map(|r| format!("<mr>{}</mr>", r.iter().map(|c| format!("<e>{c}</e>")).collect::<String>())).collect();
        let m = format!("<m>{m}</m>");
        match fences {
            Some((a, b)) => format!("<d><dPr><begChr val=\"{a}\"/><endChr val=\"{b}\"/></dPr><e>{m}</e></d>"),
            None => m,
        }
    }

    fn fence(&mut self) -> String {
        let t = self.peek().unwrap_or("").to_string();
        self.at += 1;
        let t = t.trim_start_matches('\\');
        let sign = SIGNS.iter().find(|s| s.0 == t.to_ascii_lowercase()).map_or(t, |s| s.1);
        let mut s = String::new();
        escape(&mut s, if sign == "." { "" } else { sign });
        s
    }

    fn factor(&mut self) -> String {
        let Some(t) = self.peek().map(|s| s.to_string()) else { return String::new() };
        let word = self.word();
        self.at += 1;
        if t == "{" {
            let roman = self.roman;
            let g = self.group();
            self.roman = roman;
            return g;
        }
        if let Some(q) = t.strip_prefix('"') {
            return run(q.trim_end_matches('"'), true);
        }
        match t.as_str() {
            "~" => return run("\u{2005}", true),
            "`" => return run("\u{2009}", true),
            "<=" => return run("≤", true),
            ">=" => return run("≥", true),
            "!=" => return run("≠", true),
            "+-" => return run("±", true),
            "-+" => return run("∓", true),
            "->" => return run("→", true),
            "<-" => return run("←", true),
            "==" => return run("≡", true),
            "<<" => return run("≪", true),
            ">>" => return run("≫", true),
            "-" => return run("−", true),
            "'" => return run("′", true),
            "*" if self.lang == Language::WordPerfect => return run("∗", true),
            _ => {}
        }
        if !t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '\\') {
            return run(&t, t.chars().all(|c| !c.is_alphabetic()) || self.roman);
        }
        if let Some(a) = ACCENTS.iter().find(|a| a.0 == word) {
            let e = self.argument();
            return format!("<acc><accPr><chr val=\"{}\"/></accPr><e>{e}</e></acc>", a.1);
        }
        match word.as_str() {
            "sqrt" => {
                let e = self.argument();
                return format!("<rad><radPr><degHide val=\"1\"/></radPr><deg/><e>{e}</e></rad>");
            }
            "nroot" | "root" => {
                let deg = self.argument();
                self.take("of");
                let e = self.argument();
                return format!("<rad><deg>{deg}</deg><e>{e}</e></rad>");
            }
            "under" | "underline" => {
                let e = self.argument();
                return format!("<bar><barPr><pos val=\"bot\"/></barPr><e>{e}</e></bar>");
            }
            "left" => {
                let a = self.fence();
                let e = self.row();
                let b = if self.take("right") { self.fence() } else { String::new() };
                return format!("<d><dPr><begChr val=\"{a}\"/><endChr val=\"{b}\"/></dPr><e>{e}</e></d>");
            }
            "binom" | "choose" | "binomlsm" => {
                let (a, b) = (self.argument(), self.argument());
                return format!("<d><e><f><fPr><type val=\"noBar\"/></fPr><num>{a}</num><den>{b}</den></f></e></d>");
            }
            "matrix" | "stack" | "stackalign" | "pile" | "lpile" | "cpile" | "rpile" | "eqalign" | "matform" => return self.matrix(None),
            "pmatrix" => return self.matrix(Some(("(", ")"))),
            "bmatrix" => return self.matrix(Some(("[", "]"))),
            "dmatrix" => return self.matrix(Some(("|", "|"))),
            "cases" => return self.matrix(Some(("{", ""))),
            "rm" | "func" | "roman" => {
                self.roman = true;
                return String::new();
            }
            "it" | "ital" => {
                self.roman = false;
                return String::new();
            }
            "alignl" | "alignc" | "alignr" => return String::new(),
            "bold" | "size" | "horz" | "phantom" | "nospace" | "longdiv" | "of" => return String::new(),
            _ => {}
        }
        if let Some(g) = GREEK.iter().find(|g| g.0 == word) {
            let big = t.trim_start_matches('\\').starts_with(|c: char| c.is_ascii_uppercase());
            return run(if big { g.2 } else { g.1 }.encode_utf8(&mut [0; 4]), big || self.roman);
        }
        if FUNCTIONS.contains(&word.as_str()) && word != "inf" {
            return run(&t, true);
        }
        if let Some(s) = SIGNS.iter().find(|s| s.0 == word) {
            return run(s.1, true);
        }
        run(t.trim_start_matches('\\'), self.roman)
    }
}

/// An equation as Office math.
pub fn read(t: &str, lang: Language) -> String {
    let mut p = Parser { tokens: tokens(t), at: 0, lang, roman: false, depth: 0 };
    let mut lines = vec![String::new()];
    while p.at < p.tokens.len() {
        let t = p.row();
        lines.last_mut().unwrap().push_str(&t);
        match p.peek() {
            Some("#") => lines.push(String::new()),
            None => {}
            _ => {}
        }
        p.at += 1;
    }
    if lines.len() > 1 {
        let rows: String = lines.iter().map(|l| format!("<e>{l}</e>")).collect();
        return format!("<oMath><eqArr>{rows}</eqArr></oMath>");
    }
    format!("<oMath>{}</oMath>", lines[0])
}

pub fn wordperfect(t: &str) -> String {
    read(t, Language::WordPerfect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equations() {
        let plain = |t: &str| wordperfect(t).replace("<r>", "").replace("</r>", "").replace("<rPr><sty val=\"p\"/></rPr>", "").replace("<t>", "").replace("</t>", "");
        assert_eq!(plain("{a+b} over 2"), "<oMath><f><num>a+b</num><den>2</den></f></oMath>");
        assert_eq!(plain("x_i^2"), "<oMath><sSubSup><e>x</e><sub>i</sub><sup>2</sup></sSubSup></oMath>");
        assert!(plain("sum from {i=1} to n P(z_i)").contains("<chr val=\"∑\"/><limLoc val=\"undOvr\"/></naryPr><sub>i=1</sub><sup>n</sup><e>P</e></nary>("));
        assert!(plain("left [ matrix{a & b # c & d} right ]").contains("<m><mr><e>a</e><e>b</e></mr><mr><e>c</e><e>d</e></mr></m></e></d>"));
        // Whatever is wrong ends.
        for t in ["{{{", "}}}", "over", "sqrt", "left (", "matrix{", "a over", "^^^", &"{".repeat(500)] {
            wordperfect(t);
        }
    }
}
