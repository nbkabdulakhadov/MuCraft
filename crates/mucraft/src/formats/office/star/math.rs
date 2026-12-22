//! Formulas of StarMath 3 to 5 (`.smf`): the text of the formula in
//! StarMath's language, written here as MathML.

use super::super::word::escape;
use super::Cfb;
use crate::util::codepage;

/// The formula of a document as MathML.
pub fn math(c: &Cfb) -> Option<String> {
    let d = c.stream("StarMathDocument")?;
    // A mark and a version, then records with a letter each: the text comes
    // first.
    if !matches!(d.get(..4)?, b"30MS" | b"SM30" | b"0304") || *d.get(8)? != b'T' {
        return None;
    }
    let n = u16::from_le_bytes([*d.get(9)?, *d.get(10)?]) as usize;
    Some(mathml(&codepage::decode(1252, d.get(11..11 + n)?)))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Relation,
    Sum,
    Product,
    /// A sign by itself.
    Sign,
    Open,
    Close,
    /// Large operators, with limits.
    Large,
    /// Marks over letters.
    Mark,
}

/// Words and signs, what they are and how they are written.
const WORDS: &[(&str, Kind, &str)] = {
    use Kind::*;
    &[
        ("=", Relation, "="), ("<>", Relation, "≠"), ("neq", Relation, "≠"), ("<", Relation, "<"), ("lt", Relation, "<"), (">", Relation, ">"), ("gt", Relation, ">"),
        ("<=", Relation, "≤"), ("le", Relation, "≤"), (">=", Relation, "≥"), ("ge", Relation, "≥"), ("leslant", Relation, "⩽"), ("geslant", Relation, "⩾"),
        ("<<", Relation, "≪"), ("ll", Relation, "≪"), (">>", Relation, "≫"), ("gg", Relation, "≫"), ("approx", Relation, "≈"), ("sim", Relation, "∼"), ("simeq", Relation, "≃"),
        ("equiv", Relation, "≡"), ("prop", Relation, "∝"), ("parallel", Relation, "∥"), ("ortho", Relation, "⊥"), ("divides", Relation, "∣"), ("ndivides", Relation, "∤"),
        ("in", Relation, "∈"), ("notin", Relation, "∉"), ("ni", Relation, "∋"), ("owns", Relation, "∋"), ("subset", Relation, "⊂"), ("subseteq", Relation, "⊆"),
        ("supset", Relation, "⊃"), ("supseteq", Relation, "⊇"), ("nsubset", Relation, "⊄"), ("nsupset", Relation, "⊅"), ("nsubseteq", Relation, "⊈"), ("nsupseteq", Relation, "⊉"),
        ("def", Relation, "≝"), ("toward", Relation, "→"), ("transl", Relation, "⊷"), ("transr", Relation, "⊶"),
        ("+", Sum, "+"), ("-", Sum, "−"), ("+-", Sum, "±"), ("plusminus", Sum, "±"), ("-+", Sum, "∓"), ("minusplus", Sum, "∓"), ("or", Sum, "∨"), ("|", Sum, "∨"), ("union", Sum, "∪"), ("oplus", Sum, "⊕"), ("ominus", Sum, "⊖"),
        ("*", Product, "∗"), ("cdot", Product, "⋅"), ("times", Product, "×"), ("div", Product, "÷"), ("/", Product, "/"), ("slash", Product, "/"), ("and", Product, "∧"), ("&", Product, "∧"),
        ("intersection", Product, "∩"), ("setminus", Product, "∖"), ("bslash", Product, "∖"), ("odot", Product, "⊙"), ("otimes", Product, "⊗"), ("odivide", Product, "⊘"),
        ("infinity", Sign, "∞"), ("infty", Sign, "∞"), ("partial", Sign, "∂"), ("nabla", Sign, "∇"), ("exists", Sign, "∃"), ("forall", Sign, "∀"), ("hbar", Sign, "ℏ"), ("lambdabar", Sign, "ƛ"),
        ("re", Sign, "ℜ"), ("im", Sign, "ℑ"), ("wp", Sign, "℘"), ("aleph", Sign, "ℵ"), ("emptyset", Sign, "∅"), ("leftarrow", Sign, "←"), ("rightarrow", Sign, "→"), ("uparrow", Sign, "↑"),
        ("downarrow", Sign, "↓"), ("dlarrow", Sign, "⇐"), ("drarrow", Sign, "⇒"), ("dlrarrow", Sign, "⇔"), ("dotsaxis", Sign, "⋯"), ("dotslow", Sign, "…"), ("dotsvert", Sign, "⋮"), ("dotsup", Sign, "⋰"),
        ("dotsdiag", Sign, "⋰"), ("dotsdown", Sign, "⋱"), ("setn", Sign, "ℕ"), ("setz", Sign, "ℤ"), ("setq", Sign, "ℚ"), ("setr", Sign, "ℝ"), ("setc", Sign, "ℂ"), ("backepsilon", Sign, "∍"),
        ("circ", Sign, "∘"), ("<?>", Sign, "□"), (",", Sign, ","), (";", Sign, ";"), (":", Sign, ":"), (".", Sign, "."), ("!", Sign, "!"), ("mline", Sign, "|"),
        ("(", Open, "("), ("[", Open, "["), ("lbrace", Open, "{"), ("langle", Open, "⟨"), ("lceil", Open, "⌈"), ("lfloor", Open, "⌊"), ("lline", Open, "|"), ("ldline", Open, "‖"), ("ldbracket", Open, "⟦"),
        (")", Close, ")"), ("]", Close, "]"), ("rbrace", Close, "}"), ("rangle", Close, "⟩"), ("rceil", Close, "⌉"), ("rfloor", Close, "⌋"), ("rline", Close, "|"), ("rdline", Close, "‖"), ("rdbracket", Close, "⟧"),
        ("sum", Large, "∑"), ("prod", Large, "∏"), ("coprod", Large, "∐"), ("int", Large, "∫"), ("iint", Large, "∬"), ("iiint", Large, "∭"), ("lint", Large, "∮"), ("llint", Large, "∯"), ("lllint", Large, "∰"),
        ("lim", Large, "lim"), ("liminf", Large, "lim inf"), ("limsup", Large, "lim sup"),
        ("acute", Mark, "´"), ("grave", Mark, "`"), ("check", Mark, "ˇ"), ("breve", Mark, "˘"), ("circle", Mark, "˚"), ("dot", Mark, "˙"), ("ddot", Mark, "¨"), ("dddot", Mark, "⃛"), ("bar", Mark, "¯"),
        ("vec", Mark, "→"), ("tilde", Mark, "~"), ("hat", Mark, "^"), ("widevec", Mark, "→"), ("widetilde", Mark, "~"), ("widehat", Mark, "^"), ("overline", Mark, "¯"),
    ]
};

const FUNCTIONS: &[&str] = &["sin", "cos", "tan", "cot", "sinh", "cosh", "tanh", "coth", "arcsin", "arccos", "arctan", "arccot", "arsinh", "arcosh", "artanh", "arcoth", "ln", "log", "exp"];

const COLORS: &[&str] = &["black", "white", "red", "green", "blue", "cyan", "magenta", "yellow", "gray", "lime", "maroon", "navy", "olive", "purple", "silver", "teal", "aqua", "fuchsia"];

const GREEK: &[(&str, &str, &str)] = &[
    ("alpha", "α", "Α"), ("beta", "β", "Β"), ("gamma", "γ", "Γ"), ("delta", "δ", "Δ"), ("epsilon", "ϵ", "Ε"), ("zeta", "ζ", "Ζ"), ("eta", "η", "Η"), ("theta", "θ", "Θ"), ("iota", "ι", "Ι"), ("kappa", "κ", "Κ"), ("lambda", "λ", "Λ"), ("mu", "μ", "Μ"),
    ("nu", "ν", "Ν"), ("xi", "ξ", "Ξ"), ("omicron", "ο", "Ο"), ("pi", "π", "Π"), ("rho", "ρ", "Ρ"), ("sigma", "σ", "Σ"), ("tau", "τ", "Τ"), ("upsilon", "υ", "Υ"), ("phi", "ϕ", "Φ"), ("chi", "χ", "Χ"), ("psi", "ψ", "Ψ"), ("omega", "ω", "Ω"),
    ("varepsilon", "ε", "Ε"), ("vartheta", "ϑ", "Θ"), ("varpi", "ϖ", "Π"), ("varrho", "ϱ", "Ρ"), ("varsigma", "ς", "Σ"), ("varphi", "φ", "Φ"),
    ("and", "∧", "∧"), ("or", "∨", "∨"), ("angle", "∠", "∠"), ("element", "∈", "∈"), ("noelement", "∉", "∉"), ("identical", "≡", "≡"), ("infinite", "∞", "∞"), ("notequal", "≠", "≠"), ("perthousand", "‰", "‰"),
    ("strictlygreaterthan", "≫", "≫"), ("strictlylessthan", "≪", "≪"), ("tendto", "→", "→"),
];

#[derive(Clone, PartialEq)]
enum Token {
    Number(String),
    Word(String),
    Quote(String),
    /// `%name`.
    Name(String),
    Sign(&'static str),
}

/// The words of a formula, without its remarks (`%%` to the end of a line).
fn tokens(t: &str) -> Vec<Token> {
    const SIGNS: [&str; 41] = ["<?>", "##", "<<", ">>", "<=", ">=", "<>", "+-", "-+", "{", "}", "(", ")", "[", "]", "_", "^", "#", "~", "`", "=", "<", ">", "+", "-", "*", "/", "&", "|", ",", ";", ":", ".", "!", "'", "\\{", "\\}", "\\(", "\\)", "\\[", "\\]"];
    let mut out = Vec::new();
    let mut r = t;
    while let Some(c) = r.chars().next() {
        let run = |f: &dyn Fn(char) -> bool| r.find(|c| !f(c)).unwrap_or(r.len());
        let mut n = c.len_utf8();
        if r.starts_with("%%") {
            n = r.find(['\n', '\r']).unwrap_or(r.len());
        } else if c.is_whitespace() {
        } else if c.is_ascii_digit() || c == '.' && r[1..].starts_with(|c: char| c.is_ascii_digit()) {
            n = run(&|c| c.is_ascii_digit() || c == '.' || c == ',');
            // A comma or a point at the end belongs to what follows.
            n = r[..n].trim_end_matches(['.', ',']).len();
            out.push(Token::Number(r[..n].into()));
        } else if c.is_alphabetic() {
            n = run(&|c| c.is_alphanumeric());
            out.push(Token::Word(r[..n].into()));
        } else if c == '"' {
            let end = r[1..].find('"').map_or(r.len(), |i| i + 1);
            out.push(Token::Quote(r[1..end].into()));
            n = (end + 1).min(r.len());
        } else if c == '%' {
            n = 1 + r[1..].find(|c: char| !c.is_alphanumeric()).unwrap_or(r.len() - 1);
            out.push(Token::Name(r[1..n].into()));
        } else if let Some(s) = SIGNS.iter().find(|s| r.starts_with(**s)) {
            n = s.len();
            out.push(Token::Sign(s));
        } else {
            out.push(Token::Quote(c.into()));
        }
        r = &r[n..];
    }
    out
}

struct Parser {
    t: Vec<Token>,
    p: usize,
    depth: u32,
}

/// An element with text.
fn leaf(tag: &str, t: &str) -> String {
    let mut s = format!("<{tag}>");
    escape(&mut s, t);
    s + &format!("</{tag}>")
}

fn row(s: &str) -> String {
    format!("<mrow>{s}</mrow>")
}

/// The formula as MathML.
fn mathml(t: &str) -> String {
    let mut p = Parser { t: tokens(t), p: 0, depth: 0 };
    let mut lines = vec![String::new()];
    while p.p < p.t.len() {
        if p.eat("newline") {
            lines.push(String::new());
            continue;
        }
        let from = p.p;
        let x = p.relation();
        lines.last_mut().unwrap().push_str(&x);
        // What stands where it cannot is shown as it is.
        if p.p == from {
            p.p += 1;
        }
    }
    let body = if lines.len() == 1 { lines.remove(0) } else { format!("<mtable>{}</mtable>", lines.iter().map(|l| format!("<mtr><mtd>{l}</mtd></mtr>")).collect::<String>()) };
    format!("<math xmlns=\"http://www.w3.org/1998/Math/MathML\" display=\"block\">{body}</math>")
}

impl Parser {
    /// The next word in small letters, or sign.
    fn word(&self) -> String {
        match self.t.get(self.p) {
            Some(Token::Word(w)) => w.to_lowercase(),
            Some(Token::Sign(s)) => s.trim_start_matches('\\').into(),
            _ => String::new(),
        }
    }

    fn eat(&mut self, w: &str) -> bool {
        let is = self.word() == w && !self.plain_bracket();
        self.p += is as usize;
        is
    }

    /// Whether a bracket comes that has no partner (`\(`).
    fn plain_bracket(&self) -> bool {
        matches!(self.t.get(self.p), Some(Token::Sign(s)) if s.starts_with('\\'))
    }

    fn known(&self) -> Option<(Kind, &'static str)> {
        let w = self.word();
        WORDS.iter().find(|k| k.0 == w && !self.plain_bracket()).map(|k| (k.1, k.2))
    }

    /// Whether what comes ends an expression.
    fn ends(&self) -> bool {
        self.p >= self.t.len() || matches!(self.word().as_str(), "}" | "#" | "##" | "newline" | "right" | "from" | "to") && !self.plain_bracket() || self.known().is_some_and(|k| k.0 == Kind::Close)
    }

    /// Expressions after one another.
    fn list(&mut self) -> String {
        let mut s = String::new();
        while !self.ends() {
            let from = self.p;
            s += &self.relation();
            self.p = self.p.max(from + 1);
        }
        s
    }

    fn relation(&mut self) -> String {
        self.chain(Kind::Relation, |p| p.chain(Kind::Sum, Parser::product))
    }

    fn chain(&mut self, kind: Kind, next: fn(&mut Parser) -> String) -> String {
        let mut s = next(self);
        while let Some((k, t)) = self.known().filter(|k| k.0 == kind) {
            debug_assert!(k == kind);
            self.p += 1;
            s += &leaf("mo", t);
            s += &next(self);
        }
        s
    }

    fn product(&mut self) -> String {
        let mut s = self.power();
        loop {
            let w = self.word();
            if w == "over" {
                self.p += 1;
                let below = self.power();
                s = format!("<mfrac>{}{}</mfrac>", row(&s), row(&below));
            } else if w == "underbrace" || w == "overbrace" {
                self.p += 1;
                let (tag, sign) = if w == "underbrace" { ("munder", '⏟') } else { ("mover", '⏞') };
                let note = self.power();
                s = format!("<{tag}><{tag}>{}<mo>{sign}</mo></{tag}>{}</{tag}>", row(&s), row(&note));
            } else if w == "boper" {
                self.p += 1;
                s += &self.name("mo");
                s += &self.power();
            } else if let Some((_, t)) = self.known().filter(|k| k.0 == Kind::Product) {
                self.p += 1;
                s += &leaf("mo", t);
                s += &self.power();
            } else {
                return s;
            }
        }
    }

    /// The word that comes, as it is written.
    fn name(&mut self, tag: &str) -> String {
        let t = match self.t.get(self.p) {
            Some(Token::Word(w) | Token::Number(w) | Token::Quote(w)) => leaf(tag, w),
            Some(Token::Name(n)) => leaf(tag, &named(n)),
            _ => return String::new(),
        };
        self.p += 1;
        t
    }

    fn power(&mut self) -> String {
        let base = self.term();
        self.scripts(base)
    }

    /// The indices and exponents after something: beside it, before it,
    /// over and under it.
    fn scripts(&mut self, base: String) -> String {
        // Right below and above, left below and above, under and over.
        let mut at: [Option<String>; 6] = Default::default();
        loop {
            let k = match self.word().as_str() {
                "_" | "sub" | "rsub" => 0,
                "^" | "sup" | "rsup" => 1,
                "lsub" => 2,
                "lsup" => 3,
                "csub" => 4,
                "csup" => 5,
                _ => break,
            };
            self.p += 1;
            let x = self.term();
            at[k] = Some(row(&x));
        }
        let mut s = base;
        let [sub, sup, before, over, under, top] = at;
        s = pair(&s, under, top, ["munder", "mover", "munderover"]);
        if before.is_some() || over.is_some() {
            let of = |x: Option<String>| x.unwrap_or_else(|| "<none/>".into());
            return format!("<mmultiscripts>{}{}{}<mprescripts/>{}{}</mmultiscripts>", row(&s), of(sub), of(sup), of(before), of(over));
        }
        pair(&s, sub, sup, ["msub", "msup", "msubsup"])
    }

    fn term(&mut self) -> String {
        if self.depth > 60 {
            self.p = self.t.len();
            return String::new();
        }
        self.depth += 1;
        let s = self.one();
        self.depth -= 1;
        s
    }

    fn one(&mut self) -> String {
        let Some(t) = self.t.get(self.p).cloned() else { return String::new() };
        let w = self.word();
        if self.plain_bracket() {
            self.p += 1;
            return leaf("mo", &w);
        }
        if self.ends() {
            return String::new();
        }
        match &t {
            Token::Number(_) => return self.name("mn"),
            Token::Quote(_) => return self.name("mtext"),
            Token::Name(_) => return self.name("mi"),
            _ => {}
        }
        if let Some((kind, sign)) = self.known() {
            self.p += 1;
            return match kind {
                Kind::Sign => leaf("mo", sign),
                // Before something it is a sign of its own.
                Kind::Sum => format!("<mo form=\"prefix\">{sign}</mo>") + &self.power(),
                Kind::Relation | Kind::Product => leaf("mo", sign),
                Kind::Open => {
                    let inside = self.list();
                    let end = self.known().filter(|k| k.0 == Kind::Close).map_or("", |k| k.1);
                    self.p += !end.is_empty() as usize;
                    fence(sign, &inside, end)
                }
                Kind::Large => {
                    let s = if sign.starts_with('l') { leaf("mi", sign) } else { leaf("mo", sign) };
                    self.large(s)
                }
                Kind::Mark => {
                    let x = self.power();
                    format!("<mover accent=\"true\">{}{}</mover>", row(&x), leaf("mo", sign))
                }
                Kind::Close => String::new(),
            };
        }
        self.p += 1;
        match w.as_str() {
            "{" => {
                let s = self.list();
                self.eat("}");
                row(&s)
            }
            "left" => {
                let open = self.edge();
                let s = self.list();
                let end = if self.eat("right") { self.edge() } else { "" };
                fence(open, &s, end)
            }
            "abs" => {
                let s = self.power();
                fence("|", &s, "|")
            }
            "fact" => self.power() + "<mo>!</mo>",
            "neg" => "<mo form=\"prefix\">¬</mo>".to_string() + &self.power(),
            "uoper" => self.name("mo") + &self.power(),
            "oper" => {
                let s = self.name("mo");
                self.large(s)
            }
            "sqrt" => format!("<msqrt>{}</msqrt>", self.power()),
            "nroot" => {
                let n = self.power();
                format!("<mroot>{}{}</mroot>", row(&self.power()), row(&n))
            }
            "func" => self.name("mi"),
            "binom" => {
                let (a, b) = (self.term(), self.term());
                format!("<mtable><mtr><mtd>{a}</mtd></mtr><mtr><mtd>{b}</mtd></mtr></mtable>")
            }
            "stack" | "matrix" => {
                let mut s = String::from("<mtable><mtr><mtd>");
                self.eat("{");
                loop {
                    s += &self.list();
                    if self.eat("##") || w == "stack" && self.eat("#") {
                        s += "</mtd></mtr><mtr><mtd>";
                    } else if self.eat("#") {
                        s += "</mtd><mtd>";
                    } else {
                        break;
                    }
                }
                self.eat("}");
                s + "</mtd></mtr></mtable>"
            }
            "underline" | "overstrike" => row(&self.power()),
            "phantom" => {
                self.power();
                String::new()
            }
            "bold" | "nbold" | "ital" | "italic" | "nitalic" | "alignl" | "alignc" | "alignr" | "alignt" | "alignb" | "alignm" | "nospace" => self.power(),
            "size" | "color" | "font" => {
                if w == "size" {
                    // A size may say how much larger or smaller.
                    while matches!(self.word().as_str(), "+" | "-" | "*" | "/") {
                        self.p += 1;
                    }
                }
                self.p += 1;
                let k = match self.t.get(self.p.wrapping_sub(1)) { Some(Token::Word(k)) => k.to_lowercase(), _ => String::new() };
                let s = self.power();
                if w == "color" && COLORS.contains(&k.as_str()) { format!("<mstyle mathcolor=\"{k}\">{s}</mstyle>") } else { s }
            }
            "~" => "<mspace width=\"1em\"/>".into(),
            "`" => "<mspace width=\"0.25em\"/>".into(),
            f if FUNCTIONS.contains(&f) => leaf("mi", f),
            _ => match &t {
                // Words are in italics, as single letters are.
                Token::Word(t) => leaf("mi", t).replacen("<mi>", "<mi mathvariant=\"italic\">", 1),
                Token::Sign(s) => leaf("mo", s),
                _ => String::new(),
            },
        }
    }

    /// The bracket after `left` or `right`.
    fn edge(&mut self) -> &'static str {
        let k = self.known().filter(|k| matches!(k.0, Kind::Open | Kind::Close) || k.1 == "|");
        self.p += (k.is_some() || self.word() == "none") as usize;
        k.map_or("", |k| k.1)
    }

    /// A large operator with its limits, and what it applies to.
    fn large(&mut self, sign: String) -> String {
        let (mut from, mut to) = (None, None);
        loop {
            if self.eat("from") {
                from = Some(row(&self.relation()));
            } else if self.eat("to") {
                to = Some(row(&self.relation()));
            } else {
                break;
            }
        }
        let s = pair(&sign, from, to, ["munder", "mover", "munderover"]);
        let s = self.scripts(s);
        s + &self.power()
    }
}

/// Something with what is below and above it.
fn pair(s: &str, below: Option<String>, above: Option<String>, tags: [&str; 3]) -> String {
    let base = if s.starts_with("<mo>") || s.starts_with("<mi") && s.matches('<').count() == 2 { s.to_string() } else { row(s) };
    match (below, above) {
        (None, None) => s.into(),
        (Some(b), None) => format!("<{0}>{base}{b}</{0}>", tags[0]),
        (None, Some(a)) => format!("<{0}>{base}{a}</{0}>", tags[1]),
        (Some(b), Some(a)) => format!("<{0}>{base}{b}{a}</{0}>", tags[2]),
    }
}

fn fence(open: &str, s: &str, close: &str) -> String {
    format!("<mfenced open=\"{open}\" close=\"{close}\" separators=\"\">{}</mfenced>", row(s))
}

/// The sign that `%name` stands for.
fn named(n: &str) -> String {
    let low = n.to_lowercase();
    // `%ialpha` is the slanted one.
    let find = |k: &str| GREEK.iter().find(|g| g.0 == k);
    let g = find(&low).or_else(|| find(low.strip_prefix('i')?));
    let large = n.chars().any(|c| c.is_uppercase()) && !n.chars().skip(1).any(|c| c.is_lowercase());
    g.map_or_else(|| n.to_string(), |g| if large { g.2 } else { g.1 }.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(t: &str) -> String {
        let x = mathml(t);
        let x = &x[x.find('>').unwrap() + 1..x.len() - 7];
        x.replace("<mrow>", "(").replace("</mrow>", ")").replace(" mathvariant=\"italic\"", "")
    }

    #[test]
    fn language() {
        assert_eq!(says("a over b + c"), "<mfrac>((<mi>a</mi>))((<mi>b</mi>))</mfrac><mo>+</mo><mi>c</mi>".replace("((", "(").replace("))", ")"));
        assert_eq!(says("sum from{i=1} to n x_i^2"), "<munderover><mo>∑</mo>((<mi>i</mi><mo>=</mo><mn>1</mn>))(<mi>n</mi>)</munderover><msubsup><mi>x</mi>(<mi>i</mi>)(<mn>2</mn>)</msubsup>");
        assert_eq!(says("%alpha <= %GAMMA \"or so\""), "<mi>α</mi><mo>≤</mo><mi>Γ</mi><mtext>or so</mtext>");
        assert_eq!(says("sqrt{2} (x)"), "<msqrt>(<mn>2</mn>)</msqrt><mfenced open=\"(\" close=\")\" separators=\"\">(<mi>x</mi>)</mfenced>");
        assert_eq!(says("matrix{1 # 2 ## 3 # 4}").matches("<mtd>").count(), 4);
        assert_eq!(says("a newline b").matches("<mtr>").count(), 2);
        assert_eq!(says("vec v"), "<mover accent=\"true\">(<mi>v</mi>)<mo>→</mo></mover>");
        assert_eq!(says("-5 cdot 3,5"), "<mo form=\"prefix\">−</mo><mn>5</mn><mo>⋅</mo><mn>3,5</mn>");
    }

    #[test]
    fn anything() {
        let words = ["{", "}", "(", ")", "left", "right", "over", "from", "to", "sum", "x", "_", "^", "lsup", "#", "##", "matrix", "stack", "%", "%%", "\"", "size", "color", "red", "+", "-", "=", "\\(", "newline", "nroot", "3.", "é", "none", "vec", "oper"];
        let mut k = 7u32;
        for _ in 0..3000 {
            let mut t = String::new();
            for _ in 0..20 {
                k = k.wrapping_mul(1_103_515_245).wrapping_add(12345);
                t += words[(k >> 16) as usize % words.len()];
                t += if k >> 31 == 0 { " " } else { "" };
            }
            mathml(&t);
        }
        mathml(&"{".repeat(100_000));
        mathml(&"- ".repeat(100_000));
        mathml(&"a over ".repeat(2000));
    }
}
