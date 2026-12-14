//! A tolerant HTML parser (after the HTML Living Standard's tokenizer and
//! tree construction, simplified): character encodings, named and numeric
//! character references, void and raw-text elements, optional end tags
//! (paragraphs, list items, table parts, options, definition terms),
//! implicit `html`/`head`/`body`, and XHTML (`/>`, CDATA). XHTML files that
//! are well-formed XML are parsed as XML.

use super::xml::{self, Element, Node};

const VOID: &[&str] = &["area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "image", "img", "input", "keygen", "link", "meta", "param", "source", "track", "wbr"];
const RAW: &[&str] = &["script", "style", "xmp", "iframe", "noembed", "noframes", "textarea", "title", "plaintext"];
const HEAD: &[&str] = &["base", "basefont", "bgsound", "link", "meta", "noscript", "script", "style", "template", "title"];
/// Start tags that close an open `p`.
const CLOSES_P: &[&str] = &[
    "address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div", "dl", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "hr", "li", "main", "menu", "nav", "ol", "p", "pre", "section", "summary", "table", "ul", "dd", "dt", "listing", "plaintext",
];

/// Named character references (the common ones of the HTML table).
const ENTITIES: &[(&str, &str)] = &[
    ("nbsp", "\u{A0}"), ("amp", "&"), ("lt", "<"), ("gt", ">"), ("quot", "\""), ("apos", "'"), ("copy", "©"), ("reg", "®"), ("trade", "™"),
    ("hellip", "…"), ("mdash", "—"), ("ndash", "–"), ("lsquo", "‘"), ("rsquo", "’"), ("sbquo", "‚"), ("ldquo", "“"), ("rdquo", "”"), ("bdquo", "„"),
    ("laquo", "«"), ("raquo", "»"), ("lsaquo", "‹"), ("rsaquo", "›"), ("bull", "•"), ("middot", "·"), ("deg", "°"), ("plusmn", "±"), ("times", "×"),
    ("divide", "÷"), ("frac12", "½"), ("frac14", "¼"), ("frac34", "¾"), ("sup1", "¹"), ("sup2", "²"), ("sup3", "³"), ("euro", "€"), ("pound", "£"),
    ("yen", "¥"), ("cent", "¢"), ("curren", "¤"), ("sect", "§"), ("para", "¶"), ("shy", "\u{AD}"), ("iexcl", "¡"), ("iquest", "¿"), ("ordf", "ª"),
    ("ordm", "º"), ("not", "¬"), ("macr", "¯"), ("acute", "´"), ("micro", "µ"), ("cedil", "¸"), ("uml", "¨"), ("brvbar", "¦"), ("dagger", "†"),
    ("Dagger", "‡"), ("permil", "‰"), ("prime", "′"), ("Prime", "″"), ("oline", "‾"), ("frasl", "⁄"), ("larr", "←"), ("uarr", "↑"), ("rarr", "→"),
    ("darr", "↓"), ("harr", "↔"), ("lArr", "⇐"), ("rArr", "⇒"), ("hArr", "⇔"), ("forall", "∀"), ("part", "∂"), ("exist", "∃"), ("empty", "∅"),
    ("nabla", "∇"), ("isin", "∈"), ("notin", "∉"), ("ni", "∋"), ("prod", "∏"), ("sum", "∑"), ("minus", "−"), ("lowast", "∗"), ("radic", "√"),
    ("prop", "∝"), ("infin", "∞"), ("ang", "∠"), ("and", "∧"), ("or", "∨"), ("cap", "∩"), ("cup", "∪"), ("int", "∫"), ("there4", "∴"), ("sim", "∼"),
    ("cong", "≅"), ("asymp", "≈"), ("ne", "≠"), ("equiv", "≡"), ("le", "≤"), ("ge", "≥"), ("sub", "⊂"), ("sup", "⊃"), ("sube", "⊆"), ("supe", "⊇"),
    ("oplus", "⊕"), ("otimes", "⊗"), ("perp", "⊥"), ("sdot", "⋅"), ("loz", "◊"), ("spades", "♠"), ("clubs", "♣"), ("hearts", "♥"), ("diams", "♦"),
    ("ensp", "\u{2002}"), ("emsp", "\u{2003}"), ("thinsp", "\u{2009}"), ("zwnj", "\u{200C}"), ("zwj", "\u{200D}"), ("lrm", "\u{200E}"), ("rlm", "\u{200F}"),
    ("circ", "ˆ"), ("tilde", "˜"), ("fnof", "ƒ"), ("OElig", "Œ"), ("oelig", "œ"), ("Scaron", "Š"), ("scaron", "š"), ("Yuml", "Ÿ"),
    ("Agrave", "À"), ("Aacute", "Á"), ("Acirc", "Â"), ("Atilde", "Ã"), ("Auml", "Ä"), ("Aring", "Å"), ("AElig", "Æ"), ("Ccedil", "Ç"), ("Egrave", "È"),
    ("Eacute", "É"), ("Ecirc", "Ê"), ("Euml", "Ë"), ("Igrave", "Ì"), ("Iacute", "Í"), ("Icirc", "Î"), ("Iuml", "Ï"), ("ETH", "Ð"), ("Ntilde", "Ñ"),
    ("Ograve", "Ò"), ("Oacute", "Ó"), ("Ocirc", "Ô"), ("Otilde", "Õ"), ("Ouml", "Ö"), ("Oslash", "Ø"), ("Ugrave", "Ù"), ("Uacute", "Ú"), ("Ucirc", "Û"),
    ("Uuml", "Ü"), ("Yacute", "Ý"), ("THORN", "Þ"), ("szlig", "ß"), ("agrave", "à"), ("aacute", "á"), ("acirc", "â"), ("atilde", "ã"), ("auml", "ä"),
    ("aring", "å"), ("aelig", "æ"), ("ccedil", "ç"), ("egrave", "è"), ("eacute", "é"), ("ecirc", "ê"), ("euml", "ë"), ("igrave", "ì"), ("iacute", "í"),
    ("icirc", "î"), ("iuml", "ï"), ("eth", "ð"), ("ntilde", "ñ"), ("ograve", "ò"), ("oacute", "ó"), ("ocirc", "ô"), ("otilde", "õ"), ("ouml", "ö"),
    ("oslash", "ø"), ("ugrave", "ù"), ("uacute", "ú"), ("ucirc", "û"), ("uuml", "ü"), ("yacute", "ý"), ("thorn", "þ"), ("yuml", "ÿ"),
    ("Alpha", "Α"), ("Beta", "Β"), ("Gamma", "Γ"), ("Delta", "Δ"), ("Epsilon", "Ε"), ("Zeta", "Ζ"), ("Eta", "Η"), ("Theta", "Θ"), ("Iota", "Ι"),
    ("Kappa", "Κ"), ("Lambda", "Λ"), ("Mu", "Μ"), ("Nu", "Ν"), ("Xi", "Ξ"), ("Omicron", "Ο"), ("Pi", "Π"), ("Rho", "Ρ"), ("Sigma", "Σ"), ("Tau", "Τ"),
    ("Upsilon", "Υ"), ("Phi", "Φ"), ("Chi", "Χ"), ("Psi", "Ψ"), ("Omega", "Ω"), ("alpha", "α"), ("beta", "β"), ("gamma", "γ"), ("delta", "δ"),
    ("epsilon", "ε"), ("zeta", "ζ"), ("eta", "η"), ("theta", "θ"), ("iota", "ι"), ("kappa", "κ"), ("lambda", "λ"), ("mu", "μ"), ("nu", "ν"), ("xi", "ξ"),
    ("omicron", "ο"), ("pi", "π"), ("rho", "ρ"), ("sigmaf", "ς"), ("sigma", "σ"), ("tau", "τ"), ("upsilon", "υ"), ("phi", "φ"), ("chi", "χ"),
    ("psi", "ψ"), ("omega", "ω"), ("thetasym", "ϑ"), ("upsih", "ϒ"), ("piv", "ϖ"), ("alefsym", "ℵ"), ("image", "ℑ"), ("weierp", "℘"), ("real", "ℜ"),
    ("crarr", "↵"), ("lceil", "⌈"), ("rceil", "⌉"), ("lfloor", "⌊"), ("rfloor", "⌋"), ("lang", "⟨"), ("rang", "⟩"), ("check", "✓"), ("star", "☆"),
];

/// Windows-1252 bytes 0x80..0x9F.
const CP1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
];

/// Decodes a document: BOM, then the declared charset (XML declaration or
/// `<meta charset>`), else UTF-8 with Windows-1252 as the fallback.
pub fn decode(d: &[u8]) -> String {
    if d.starts_with(b"\xEF\xBB\xBF") || d.starts_with(b"\xFF\xFE") || d.starts_with(b"\xFE\xFF") {
        return xml::decode_text(d);
    }
    let head = String::from_utf8_lossy(&d[..d.len().min(2048)]).to_ascii_lowercase();
    let declared = head.find("charset=").or_else(|| head.find("encoding=")).map(|i| {
        let rest = &head[i..];
        let v = rest.split_once('=').map(|x| x.1).unwrap_or("");
        v.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect::<String>()
    });
    let latin = |d: &[u8]| -> String { d.iter().map(|&b| if (0x80..0xA0).contains(&b) { CP1252[(b - 0x80) as usize] } else { b as char }).collect() };
    match declared.as_deref() {
        Some("windows-1252" | "iso-8859-1" | "latin1" | "us-ascii" | "ascii" | "cp1252" | "iso-8859-15") => latin(d),
        Some("windows-1251" | "cp1251") => d
            .iter()
            .map(|&b| match b {
                0xC0..=0xFF => char::from_u32(0x410 + (b - 0xC0) as u32).unwrap_or('?'),
                0xA8 => 'Ё',
                0xB8 => 'ё',
                b if b < 0x80 => b as char,
                _ => '?',
            })
            .collect(),
        _ => match std::str::from_utf8(d) {
            Ok(s) => s.to_string(),
            Err(_) => latin(d),
        },
    }
}

/// Decodes character references in text.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        if c[i] != '&' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        if c.get(i + 1) == Some(&'#') {
            let hex = matches!(c.get(i + 2), Some('x' | 'X'));
            let start = i + if hex { 3 } else { 2 };
            let mut j = start;
            while j < c.len() && (if hex { c[j].is_ascii_hexdigit() } else { c[j].is_ascii_digit() }) {
                j += 1;
            }
            if j > start {
                let digits: String = c[start..j].iter().collect();
                let v = u32::from_str_radix(&digits, if hex { 16 } else { 10 }).unwrap_or(0xFFFD);
                // Windows-1252 numeric references.
                let ch = if (0x80..0xA0).contains(&v) { CP1252[(v - 0x80) as usize] } else { char::from_u32(v).filter(|_| v != 0).unwrap_or('\u{FFFD}') };
                out.push(ch);
                i = if c.get(j) == Some(&';') { j + 1 } else { j };
                continue;
            }
        } else {
            let mut j = i + 1;
            while j < c.len() && c[j].is_ascii_alphanumeric() && j - i <= 32 {
                j += 1;
            }
            let name: String = c[i + 1..j].iter().collect();
            // The longest known prefix (references may lack `;`).
            let mut k = name.len();
            while k > 0 {
                if let Some((_, v)) = ENTITIES.iter().find(|(n, _)| *n == &name[..k]) {
                    out.push_str(v);
                    i += 1 + k;
                    if k == name.len() && c.get(i) == Some(&';') {
                        i += 1;
                    }
                    break;
                }
                k -= 1;
            }
            if k > 0 {
                continue;
            }
        }
        out.push('&');
        i += 1;
    }
    out
}

/// Parses an HTML or XHTML document into an element tree rooted at `html`.
pub fn parse_document(d: &[u8]) -> Option<Element> {
    let text = decode(d);
    let head = text[..text.len().min(1024)].to_ascii_lowercase();
    let xmlish = head.trim_start().starts_with("<?xml") || head.contains("xmlns=\"http://www.w3.org/1999/xhtml\"") || head.contains("<fictionbook");
    if xmlish {
        if let Some(e) = xml::parse(&text) {
            return Some(e);
        }
    }
    Some(parse_html(&text))
}

struct Builder {
    stack: Vec<Element>,
}

impl Builder {
    fn open(&self, tag: &str) -> bool {
        self.stack.iter().any(|e| e.name == tag)
    }

    /// Pops the top element into its parent.
    fn pop(&mut self) {
        if self.stack.len() <= 1 {
            return;
        }
        let e = self.stack.pop().unwrap();
        self.stack.last_mut().unwrap().children.push(Node::Element(e));
    }

    /// Closes elements up to and including the innermost `tag`, stopping at
    /// any of `scope`.
    fn close(&mut self, tag: &str, scope: &[&str]) -> bool {
        let Some(pos) = self.stack.iter().rposition(|e| e.name == tag) else { return false };
        if self.stack[pos..].iter().any(|e| scope.contains(&e.name.as_str()) && e.name != tag) {
            return false;
        }
        while self.stack.len() > pos {
            self.pop();
        }
        true
    }

    fn text(&mut self, t: String) {
        if t.is_empty() {
            return;
        }
        let top = self.stack.last_mut().unwrap();
        if let Some(Node::Text(prev)) = top.children.last_mut() {
            prev.push_str(&t);
        } else {
            top.children.push(Node::Text(t));
        }
    }
}

/// The HTML tree of a string (always succeeds).
pub fn parse_html(src: &str) -> Element {
    let c: Vec<char> = src.chars().collect();
    let mut b = Builder { stack: vec![Element { name: "#root".into(), ..Default::default() }] };
    let mut i = 0;
    let mut text = String::new();
    let table_scope: &[&str] = &["table", "html"];
    let list_scope: &[&str] = &["ul", "ol", "table", "html"];
    while i < c.len() {
        if c[i] != '<' {
            text.push(c[i]);
            i += 1;
            continue;
        }
        // Comments, doctype, CDATA, processing instructions.
        let rest: String = c[i..(i + 9).min(c.len())].iter().collect();
        if rest.starts_with("<!--") {
            let s: String = c[i..].iter().collect();
            let end = s[4..].find("-->").map(|j| j + 7).unwrap_or(s.len());
            i += s[..end].chars().count();
            continue;
        }
        if rest.to_ascii_uppercase().starts_with("<![CDATA[") {
            let s: String = c[i + 9..].iter().collect();
            let end = s.find("]]>").unwrap_or(s.len());
            text.push_str(&s[..end]);
            i += 9 + s[..end].chars().count() + 3;
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            while i < c.len() && c[i] != '>' {
                i += 1;
            }
            i += 1;
            continue;
        }
        let end_tag = c.get(i + 1) == Some(&'/');
        let ns = i + if end_tag { 2 } else { 1 };
        if !c.get(ns).is_some_and(|ch| ch.is_ascii_alphabetic()) {
            text.push('<');
            i += 1;
            continue;
        }
        // Tag name.
        let mut j = ns;
        while j < c.len() && !c[j].is_whitespace() && c[j] != '>' && c[j] != '/' {
            j += 1;
        }
        let raw_name: String = c[ns..j].iter().collect();
        let name = raw_name.rsplit(':').next().unwrap_or(&raw_name).to_ascii_lowercase();
        // Attributes.
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            while j < c.len() && c[j].is_whitespace() {
                j += 1;
            }
            if j >= c.len() {
                break;
            }
            if c[j] == '>' {
                j += 1;
                break;
            }
            if c[j] == '/' {
                self_closing = true;
                j += 1;
                continue;
            }
            let a0 = j;
            while j < c.len() && !c[j].is_whitespace() && c[j] != '=' && c[j] != '>' && !(c[j] == '/' && c.get(j + 1) == Some(&'>')) {
                j += 1;
            }
            let an: String = c[a0..j].iter().collect::<String>().to_ascii_lowercase();
            while j < c.len() && c[j].is_whitespace() {
                j += 1;
            }
            let mut av = String::new();
            if j < c.len() && c[j] == '=' {
                j += 1;
                while j < c.len() && c[j].is_whitespace() {
                    j += 1;
                }
                if j < c.len() && (c[j] == '"' || c[j] == '\'') {
                    let q = c[j];
                    j += 1;
                    while j < c.len() && c[j] != q {
                        av.push(c[j]);
                        j += 1;
                    }
                    j += 1;
                } else {
                    while j < c.len() && !c[j].is_whitespace() && c[j] != '>' {
                        av.push(c[j]);
                        j += 1;
                    }
                }
            }
            if !an.is_empty() && !attrs.iter().any(|(k, _)| *k == an) {
                attrs.push((an, unescape(&av)));
            }
        }
        i = j;
        // Flush text.
        if !text.is_empty() {
            let t = unescape(&std::mem::take(&mut text));
            b.text(t);
        }
        if end_tag {
            match name.as_str() {
                "p" => {
                    if !b.close("p", &["button", "table", "html"]) {
                        // `</p>` without a paragraph makes an empty one.
                    }
                }
                "li" => {
                    b.close("li", list_scope);
                }
                "dd" | "dt" | "td" | "th" | "tr" | "thead" | "tbody" | "tfoot" | "option" | "caption" => {
                    b.close(&name, table_scope);
                }
                "br" => b.stack.last_mut().unwrap().children.push(Node::Element(Element { name: "br".into(), ..Default::default() })),
                "body" | "html" => {}
                n => {
                    b.close(n, &[]);
                }
            }
            continue;
        }
        // Implicitly closed elements.
        if CLOSES_P.contains(&name.as_str()) && b.open("p") {
            b.close("p", &["button", "table", "html"]);
        }
        match name.as_str() {
            "li" => {
                b.close("li", list_scope);
            }
            "dt" | "dd" => {
                if !b.close("dd", &["dl", "html"]) {
                    b.close("dt", &["dl", "html"]);
                }
            }
            "tr" => {
                b.close("tr", table_scope);
                for t in ["td", "th"] {
                    b.close(t, table_scope);
                }
            }
            "td" | "th" => {
                for t in ["td", "th"] {
                    b.close(t, table_scope);
                }
                // A cell outside a row gets one.
                if b.stack.last().map(|e| matches!(e.name.as_str(), "table" | "tbody" | "thead" | "tfoot")).unwrap_or(false) {
                    b.stack.push(Element { name: "tr".into(), ..Default::default() });
                }
            }
            "thead" | "tbody" | "tfoot" => {
                for t in ["thead", "tbody", "tfoot"] {
                    b.close(t, table_scope);
                }
            }
            "option" | "optgroup" => {
                b.close("option", &["select", "html"]);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if let Some(top) = b.stack.last() {
                    if matches!(top.name.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                        b.pop();
                    }
                }
            }
            "a" if b.open("a") => {
                b.close("a", &[]);
            }
            _ => {}
        }
        let el = Element { name: name.clone(), attrs, children: Vec::new() };
        if VOID.contains(&name.as_str()) || self_closing {
            b.stack.last_mut().unwrap().children.push(Node::Element(el));
            continue;
        }
        if RAW.contains(&name.as_str()) {
            // Raw text up to the end tag.
            let s: String = c[i..].iter().collect();
            let lower = s.to_ascii_lowercase();
            let close = format!("</{name}");
            let end = lower.find(&close).unwrap_or(s.len());
            let body = &s[..end];
            let mut el = el;
            let t = if matches!(name.as_str(), "title" | "textarea") { unescape(body) } else { body.to_string() };
            if !t.is_empty() {
                el.children.push(Node::Text(t));
            }
            b.stack.last_mut().unwrap().children.push(Node::Element(el));
            i += body.chars().count();
            if end < s.len() {
                let tail: String = s[end..].chars().take_while(|ch| *ch != '>').collect();
                i += tail.chars().count() + 1;
            }
            continue;
        }
        b.stack.push(el);
    }
    if !text.is_empty() {
        b.text(unescape(&text));
    }
    while b.stack.len() > 1 {
        b.pop();
    }
    normalize(b.stack.pop().unwrap())
}

/// Puts the tree under `html` with `head` and `body`.
fn normalize(root: Element) -> Element {
    let mut html = None;
    let mut loose = Vec::new();
    for n in root.children {
        match n {
            Node::Element(e) if e.name == "html" && html.is_none() => html = Some(e),
            other => loose.push(other),
        }
    }
    let mut html = html.unwrap_or_else(|| Element { name: "html".into(), ..Default::default() });
    let mut children = std::mem::take(&mut html.children);
    children.extend(loose);
    let mut head = Element { name: "head".into(), ..Default::default() };
    let mut body: Option<Element> = None;
    let mut body_children = Vec::new();
    for n in children {
        match n {
            Node::Element(e) if e.name == "head" => head.children.extend(e.children),
            Node::Element(e) if e.name == "body" => match &mut body {
                Some(b) => b.children.extend(e.children),
                None => body = Some(e),
            },
            Node::Element(e) if HEAD.contains(&e.name.as_str()) && body.is_none() && body_children.is_empty() => head.children.push(Node::Element(e)),
            Node::Text(t) if t.trim().is_empty() && body.is_none() && body_children.is_empty() => {}
            other => body_children.push(other),
        }
    }
    let mut body = body.unwrap_or_else(|| Element { name: "body".into(), ..Default::default() });
    if !body_children.is_empty() {
        let mut all = body_children;
        all.extend(std::mem::take(&mut body.children));
        body.children = all;
    }
    html.children = vec![Node::Element(head), Node::Element(body)];
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerant_html() {
        let h = parse_html("<!DOCTYPE html><title>T &amp; U</title><p>One<p>Two &mdash; &copy 2026<ul><li>a<li>b</ul><table><tr><td>1<td>2<tr><td>3</table><br><img src=x.png alt=pic><script>if (a < b) {}</script><p>&#x41;&#66;&nbsp;");
        let head = h.child("head").unwrap();
        assert_eq!(head.child("title").unwrap().text(), "T & U");
        let body = h.child("body").unwrap();
        let tags: Vec<&str> = body.elements().map(|e| e.tag()).collect();
        assert_eq!(tags, vec!["p", "p", "ul", "table", "br", "img", "script", "p"]);
        let ps: Vec<String> = body.elements().filter(|e| e.tag() == "p").map(|e| e.text()).collect();
        assert_eq!(ps, vec!["One", "Two — © 2026", "AB\u{A0}"]);
        assert_eq!(body.child("ul").unwrap().elements().count(), 2);
        let rows: Vec<usize> = body.child("table").unwrap().elements().map(|r| r.elements().count()).collect();
        assert_eq!(rows, vec![2, 1]);
        assert_eq!(body.child("img").unwrap().attr("alt"), Some("pic"));
        assert_eq!(body.child("script").unwrap().text(), "if (a < b) {}");
    }

    #[test]
    fn encodings() {
        assert_eq!(decode(b"<meta charset=\"windows-1252\">\x93hi\x94"), "<meta charset=\"windows-1252\">\u{201C}hi\u{201D}");
        assert_eq!(decode("<p>ä</p>".as_bytes()), "<p>ä</p>");
        assert_eq!(decode(b"<p>\xe4</p>"), "<p>ä</p>");
        assert_eq!(unescape("&lt;a&gt; &amp &#128; &unknown;"), "<a> & € &unknown;");
    }
}
