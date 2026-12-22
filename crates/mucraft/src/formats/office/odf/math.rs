//! Formulas: MathML, written as Office Math.

use super::super::docx;
use super::super::dom::{Child, Dom, El};
use super::super::draw::{Draw, OfficeDocument, Page, Resources};
use super::super::fonts::Fonts;
use super::super::math;
use super::super::package::Package;
use super::super::text::{CharStyle, Piece};
use super::super::word::{escape, Chars, Para, Section, Word};
use super::Odf;
use crate::error::Result;
use crate::formats::{Flow, PagedDocument};
use crate::geom::Matrix;
use std::sync::Arc;

/// A document that is one formula.
pub fn open(e: El, (title, author): (String, String), flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    let mut w = Word::new();
    (w.title, w.author) = (title, author);
    let c = Chars::default();
    w.raw(&formula(e));
    w.para(&Para { align: "center", ..Para::default() }, &c);
    Ok(Box::new(docx::open_made(w.finish(&Section::default()), "MML", flow)?))
}

/// The formula of an object, as Office Math; `None` when it is none.
pub fn of_object(o: &Odf, e: El, _: &Chars) -> Option<String> {
    if let Some(m) = e.child("math") {
        return Some(formula(m));
    }
    let href = e.attr("href")?.trim_end_matches('/');
    let d = o.files.get(&format!("{href}/content.xml")).or_else(|| o.files.get(href)).map(Dom::parse)?;
    (d.root().name() == "math").then(|| formula(d.root()))
}

/// A formula by itself, with its width, height and how much of that is
/// under the line.
pub fn alone(xml: &str, size: f32, color: [u8; 3]) -> Option<(OfficeDocument, [f32; 3])> {
    let d = Dom::parse(xml.as_bytes().to_vec());
    let m = Dom::parse(formula(d.root()).into_bytes());
    let flat = d.root().attr("display") != Some("block") && d.root().attr("displaystyle") != Some("true");
    let res = Resources::new(Package::empty(), Fonts::new());
    let style = |italic: bool, k: f32| {
        let mut c = CharStyle::plain(&res.fonts, "Cambria Math", size * k);
        c.face = res.fonts.face("Cambria Math", false, italic);
        c.color = color;
        Arc::new(c)
    };
    let Piece::Object { w, h, depth, draws } = math::object(&res.fonts, &math::read(m.root()), &style, flat) else { return None };
    let all = [w, h + depth, depth];
    let items = vec![Draw::group(Matrix::translate(0.0, all[1]), draws.to_vec())];
    (w > 0.0 && all[1] > 0.0).then(|| (OfficeDocument::new("MML", vec![Page { size: (w, all[1]), items, ..Default::default() }], res, &Flow::default()), all))
}

fn formula(e: El) -> String {
    let mut s = String::from("<oMath>");
    row(&mut s, &e.elements().collect::<Vec<_>>(), 0);
    s.push_str("</oMath>");
    s
}

/// Operators that stand before what they apply to, with limits.
fn is_big(c: char) -> bool {
    matches!(c, '∏' | '∐' | '∑' | '∫'..='∳' | '⋀'..='⋃' | '⨀'..='⨆' | '⨌')
}

/// Marks that go over letters, as they are written alone.
fn accent(t: &str) -> Option<char> {
    Some(match t.chars().next().filter(|_| t.chars().count() == 1)? {
        '^' | '\u{2C6}' | '\u{302}' => '\u{302}',
        '~' | '\u{2DC}' | '\u{303}' => '\u{303}',
        '\u{B4}' | '\u{2CA}' | '\u{301}' => '\u{301}',
        '`' | '\u{2CB}' | '\u{300}' => '\u{300}',
        '\u{2D8}' | '\u{306}' => '\u{306}',
        '\u{2C7}' | '\u{30C}' => '\u{30C}',
        '\u{2D9}' | '.' | '\u{307}' => '\u{307}',
        '\u{A8}' | '\u{308}' => '\u{308}',
        '\u{20DB}' => '\u{20DB}',
        '\u{2DA}' | '\u{30A}' => '\u{30A}',
        '→' | '⃗' => '\u{20D7}',
        _ => return None,
    })
}

/// The text of an element without the space around it.
fn word(e: El) -> String {
    e.text().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What an element is when all that is around it says nothing.
fn core(e: El<'_>) -> El<'_> {
    let mut e = e;
    for _ in 0..20 {
        let mut k = e.elements().filter(|k| !k.name().starts_with("annotation"));
        match (e.name(), k.next(), k.next()) {
            ("mrow" | "mstyle" | "semantics" | "mpadded", Some(x), None) => e = x,
            ("semantics", Some(x), _) => e = x,
            _ => break,
        }
    }
    e
}

fn text(s: &mut String, t: &str, plain: bool) {
    if t.is_empty() {
        return;
    }
    s.push_str("<r>");
    if plain {
        s.push_str("<rPr><sty val=\"p\"/></rPr>");
    }
    s.push_str("<t>");
    escape(s, t);
    s.push_str("</t></r>");
}

/// Elements one after the other: fences go around what is between them, and
/// large operators before what follows.
fn row<'a>(s: &mut String, list: &[El<'a>], depth: u8) {
    let fence = |e: &El<'a>| -> Option<(String, bool, Option<&'a str>)> {
        let e = core(*e);
        (e.name() == "mo").then(|| (word(e), e.attr("fence") == Some("true") || e.attr("stretchy") == Some("true"), e.attr("form")))
    };
    let opens = |t: &str| matches!(t, "(" | "[" | "{" | "⟨" | "〈" | "⌊" | "⌈" | "⟦" | "|" | "∥" | "‖" | "");
    let mut i = 0;
    while i < list.len() {
        if let Some((open, true, _)) = fence(&list[i]).filter(|f| opens(&f.0) && f.2 != Some("postfix")) {
            // Its partner is the next that closes as many as were opened.
            let mut nest = 0;
            let end = (i + 1..list.len()).find(|&k| {
                let Some((t, true, f)) = fence(&list[k]) else { return false };
                let same = matches!(t.as_str(), "|" | "∥" | "‖" | "");
                let begins = f == Some("prefix") || f.is_none() && opens(&t) && !same;
                if begins {
                    nest += 1;
                    return false;
                }
                nest -= 1;
                nest < 0
            });
            if let Some(end) = end {
                let close = fence(&list[end]).map(|f| f.0).unwrap_or_default();
                s.push_str("<d><dPr>");
                for (n, t) in [("begChr", &open), ("endChr", &close)] {
                    s.push_str(&format!("<{n} val=\""));
                    escape(s, t);
                    s.push_str("\"/>");
                }
                s.push_str("</dPr><e>");
                row(s, &list[i + 1..end], depth);
                s.push_str("</e></d>");
                i = end + 1;
                continue;
            }
        }
        element(s, list[i], depth);
        i += 1;
    }
}

fn part(s: &mut String, tag: &str, e: Option<&El>, depth: u8) {
    s.push_str(&format!("<{tag}>"));
    if let Some(e) = e {
        element(s, *e, depth);
    }
    s.push_str(&format!("</{tag}>"));
}

fn element(s: &mut String, e: El, depth: u8) {
    if depth > 60 {
        return;
    }
    let depth = depth + 1;
    let k: Vec<El> = e.elements().collect();
    // An operator with limits: what it is of follows it.
    let big = |e: Option<&El>| e.map(|e| core(*e)).filter(|e| e.name() == "mo").map(|e| word(e)).and_then(|t| t.chars().next().filter(|c| t.chars().count() == 1 && is_big(*c)));
    let nary = |s: &mut String, c: char, sub: Option<&El>, sup: Option<&El>, beside: bool| {
        s.push_str("<nary><naryPr><chr val=\"");
        s.push(c);
        s.push_str(&format!("\"/><limLoc val=\"{}\"/>{}{}</naryPr>", if beside { "subSup" } else { "undOvr" }, if sub.is_none() { "<subHide/>" } else { "" }, if sup.is_none() { "<supHide/>" } else { "" }));
        part(s, "sub", sub, depth);
        part(s, "sup", sup, depth);
        s.push_str("<e/></nary>");
    };
    match e.name() {
        "mi" => {
            let t = word(e);
            let plain = match e.attr("mathvariant").or(e.attr("fontstyle")) {
                Some(v) => !v.contains("italic"),
                None => t.chars().count() != 1,
            };
            text(s, &t, plain);
        }
        "mn" | "ms" => text(s, &word(e), true),
        "mtext" => {
            // Its spaces count.
            let t: String = e.nodes().filter_map(|n| if let Child::Text(t) = n { Some(t.into_owned()) } else { None }).collect();
            text(s, &t, true);
        }
        "mo" => {
            let t = word(e);
            let c = t.chars().next().filter(|_| t.chars().count() == 1);
            match c {
                // Those that only tell how things belong together.
                Some('\u{2061}' | '\u{2062}' | '\u{2063}' | '\u{2064}') => {}
                Some(c) if is_big(c) => nary(s, c, None, None, true),
                Some('-') => text(s, "−", true),
                // A little room around operators and relations.
                Some('+' | '−' | '±' | '∓' | '×' | '÷' | '⋅' | '=' | '<' | '>' | '≤' | '≥' | '≠' | '≈' | '≡' | '∈' | '→' | '⇒' | '⇔' | '∪' | '∩' | '∼') if e.attr("form") != Some("prefix") => text(s, &t, true),
                Some(',' | ';') => text(s, &format!("{t}\u{2009}"), true),
                _ => text(s, &t, true),
            }
        }
        "mspace" => {
            let wide = e.attr("width").and_then(|w| w.trim().strip_suffix("em").and_then(|w| w.parse::<f32>().ok()).or_else(|| super::len(w).map(|v| v / 12.0))).unwrap_or(0.0);
            text(s, &"\u{2009}".repeat((wide * 6.0).round().clamp(0.0, 60.0) as usize), true);
        }
        "mfrac" => {
            let none = e.attr("linethickness").is_some_and(|l| l.trim_start().starts_with('0') && !l.contains(|c: char| ('1'..='9').contains(&c)));
            let kind = if none { "noBar" } else if e.attr("bevelled") == Some("true") { "skw" } else { "bar" };
            s.push_str(&format!("<f><fPr><type val=\"{kind}\"/></fPr>"));
            part(s, "num", k.first(), depth);
            part(s, "den", k.get(1), depth);
            s.push_str("</f>");
        }
        "msub" | "msup" | "msubsup" => {
            let (sub, sup) = match e.name() {
                "msub" => (k.get(1), None),
                "msup" => (None, k.get(1)),
                _ => (k.get(1), k.get(2)),
            };
            if let Some(c) = big(k.first()) {
                return nary(s, c, sub, sup, true);
            }
            let tag = match (sub.is_some(), sup.is_some()) {
                (true, true) => "sSubSup",
                (true, false) => "sSub",
                _ => "sSup",
            };
            s.push_str(&format!("<{tag}>"));
            part(s, "e", k.first(), depth);
            if sub.is_some() {
                part(s, "sub", sub, depth);
            }
            if sup.is_some() {
                part(s, "sup", sup, depth);
            }
            s.push_str(&format!("</{tag}>"));
        }
        "munder" | "mover" | "munderover" => {
            let (below, above) = match e.name() {
                "munder" => (k.get(1), None),
                "mover" => (None, k.get(1)),
                _ => (k.get(1), k.get(2)),
            };
            if let Some(c) = big(k.first()) {
                return nary(s, c, below, above, false);
            }
            let mark = above.filter(|_| below.is_none()).map(|a| core(*a)).filter(|a| a.name() == "mo").map(word).unwrap_or_default();
            if let Some(c) = accent(&mark) {
                s.push_str("<acc><accPr><chr val=\"");
                s.push(c);
                s.push_str("\"/></accPr>");
                part(s, "e", k.first(), depth);
                s.push_str("</acc>");
                return;
            }
            let rule = |t: &str| matches!(t, "¯" | "‾" | "_" | "\u{332}" | "\u{305}" | "―" | "\u{33F}");
            let under = below.filter(|_| above.is_none()).map(|a| core(*a)).filter(|a| a.name() == "mo").map(word).unwrap_or_default();
            if rule(&mark) || rule(&under) {
                s.push_str(&format!("<bar><barPr><pos val=\"{}\"/></barPr>", if rule(&mark) { "top" } else { "bot" }));
                part(s, "e", k.first(), depth);
                s.push_str("</bar>");
                return;
            }
            // First what is below, then what is above all of that.
            if above.is_some() {
                s.push_str("<limUpp><e>");
            }
            if below.is_some() {
                s.push_str("<limLow>");
                part(s, "e", k.first(), depth);
                part(s, "lim", below, depth);
                s.push_str("</limLow>");
            } else if let Some(b) = k.first() {
                element(s, *b, depth);
            }
            if above.is_some() {
                s.push_str("</e>");
                part(s, "lim", above, depth);
                s.push_str("</limUpp>");
            }
        }
        "msqrt" => {
            s.push_str("<rad><radPr><degHide/></radPr><deg/><e>");
            row(s, &k, depth);
            s.push_str("</e></rad>");
        }
        "mroot" => {
            s.push_str("<rad>");
            part(s, "deg", k.get(1), depth);
            part(s, "e", k.first(), depth);
            s.push_str("</rad>");
        }
        "mfenced" => {
            s.push_str("<d><dPr>");
            for (n, v) in [("begChr", e.attr_text("open").unwrap_or("(".into())), ("sepChr", e.attr_text("separators").map_or(",".into(), |t| t.trim().chars().next().map(|c| c.to_string()).unwrap_or_default().into())), ("endChr", e.attr_text("close").unwrap_or(")".into()))] {
                s.push_str(&format!("<{n} val=\""));
                escape(s, &v);
                s.push_str("\"/>");
            }
            s.push_str("</dPr>");
            for x in &k {
                part(s, "e", Some(x), depth);
            }
            s.push_str("</d>");
        }
        "mtable" => {
            s.push_str("<m>");
            for r in k.iter().filter(|r| matches!(r.name(), "mtr" | "mlabeledtr")) {
                s.push_str("<mr>");
                for c in r.elements() {
                    s.push_str("<e>");
                    row(s, &c.elements().collect::<Vec<_>>(), depth);
                    s.push_str("</e>");
                }
                s.push_str("</mr>");
            }
            s.push_str("</m>");
        }
        "mmultiscripts" => {
            let at = k.iter().position(|x| x.name() == "mprescripts").unwrap_or(k.len());
            let none = |x: Option<&El>| x.is_none_or(|x| x.name() == "none");
            let pair = |s: &mut String, sub: Option<&El>, sup: Option<&El>| {
                part(s, "sub", sub.filter(|x| !none(Some(x))), depth);
                part(s, "sup", sup.filter(|x| !none(Some(x))), depth);
            };
            let before: Vec<&El> = k.iter().skip(at + 1).collect();
            for p in before.chunks(2) {
                s.push_str("<sSubSup><e/>");
                pair(s, p.first().copied(), p.get(1).copied());
                s.push_str("</sSubSup>");
            }
            let after: Vec<&El> = k.iter().take(at).skip(1).collect();
            s.push_str("<sSubSup>");
            part(s, "e", k.first(), depth);
            pair(s, after.first().copied(), after.get(1).copied());
            s.push_str("</sSubSup>");
        }
        "semantics" | "maction" => {
            if let Some(x) = k.iter().find(|x| !x.name().starts_with("annotation")) {
                element(s, *x, depth);
            }
        }
        "annotation" | "annotation-xml" | "mphantom" | "none" | "mprescripts" => {}
        _ => row(s, &k, depth),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mathml_as_office_math() {
        let d = Dom::parse(b"<math><semantics><mrow><msup><mi>a</mi><mn>2</mn></msup><mo stretchy=\"true\" fence=\"true\">(</mo><mfrac><mn>1</mn><mi>sin</mi></mfrac><mo stretchy=\"true\" fence=\"true\">)</mo><munderover><mo>&#8721;</mo><mi>i</mi><mi>n</mi></munderover><msqrt><mi>x</mi></msqrt></mrow><annotation>no</annotation></semantics></math>".to_vec());
        let s = formula(d.root());
        let t = Dom::parse(s.clone().into_bytes());
        assert_eq!(t.root().name(), "oMath");
        assert_eq!(t.root().elements().map(|e| e.name()).collect::<Vec<_>>(), ["sSup", "d", "nary", "rad"], "{s}");
        assert!(s.contains("<begChr val=\"(\"/>") && !s.contains("no<"), "{s}");
        assert_eq!(open(d.root(), Default::default(), &Default::default()).unwrap().page_count(), 1);
    }
}
