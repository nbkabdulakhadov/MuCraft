//! Markdown (CommonMark's usual parts, with the tables, strikethrough and
//! task lists that GitHub adds), turned into HTML.

/// Writes text with what HTML would take for markup escaped.
fn escape(out: &mut String, t: &str) {
    for c in t.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

const CSS: &str = "body{font-family:sans-serif;font-size:11pt;line-height:1.45}code,pre{font-family:monospace;font-size:0.9em}pre{background:#f4f4f4;padding:8px;white-space:pre-wrap}code{background:#f4f4f4}pre code{font-size:1em}blockquote{border-left:3px solid #ccc;margin-left:0;padding-left:12px;color:#555}table{border-collapse:collapse;margin:8px 0}td,th{border:1px solid #bbb;padding:4px 8px}h1,h2{border-bottom:1px solid #ddd;padding-bottom:3px}img{max-width:100%}";

/// A page of HTML from Markdown.
pub fn to_html(text: &str) -> String {
    format!("<!DOCTYPE html><html><head><style>{CSS}</style></head><body>{}</body></html>", fragment(text))
}

/// What goes into the body of such a page.
pub fn fragment(text: &str) -> String {
    let text = text.trim_start_matches('\u{FEFF}').replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
    let mut lines: Vec<&str> = text.split('\n').collect();
    // What some tools keep before the text.
    if lines.first().is_some_and(|l| l.trim_end() == "---") {
        if let Some(end) = lines.iter().skip(1).position(|l| matches!(l.trim_end(), "---" | "...")) {
            lines.drain(..end + 2);
        }
    }
    let mut refs = Vec::new();
    lines.retain(|l| match definition(l) {
        Some(d) => {
            refs.push(d);
            false
        }
        None => true,
    });
    let mut out = String::new();
    blocks(&mut out, &lines, &refs, 0, false);
    out
}

type Refs = [(String, String)];

/// `[name]: address`
fn definition(l: &str) -> Option<(String, String)> {
    let t = l.trim_start();
    if l.len() - t.len() > 3 {
        return None;
    }
    let (name, rest) = t.strip_prefix('[')?.split_once("]:")?;
    let to = rest.split_whitespace().next()?.trim_start_matches('<').trim_end_matches('>');
    (!name.is_empty() && !name.starts_with('^')).then(|| (name.to_lowercase(), to.to_string()))
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

/// The mark of a list item: whether it is a number, which, and the width up
/// to the text.
fn item(l: &str) -> Option<(Option<u32>, usize)> {
    let pad = indent(l);
    let t = &l[pad..];
    let b = t.as_bytes();
    let (n, mark) = match b.first()? {
        b'-' | b'*' | b'+' => (None, 1),
        b'0'..=b'9' => {
            let k = b.iter().take_while(|c| c.is_ascii_digit()).count();
            if k > 9 || !matches!(b.get(k), Some(b'.' | b')')) {
                return None;
            }
            (t[..k].parse().ok(), k + 1)
        }
        _ => return None,
    };
    let rest = &t[mark..];
    if rest.is_empty() {
        return Some((n, pad + mark + 1));
    }
    let space = indent(rest);
    (space > 0).then_some((n, pad + mark + if space > 4 { 1 } else { space }))
}

fn rule(l: &str) -> bool {
    let t: String = l.chars().filter(|c| *c != ' ').collect();
    t.len() >= 3 && ['-', '*', '_'].into_iter().any(|m| t.chars().all(|c| c == m)) && indent(l) < 4
}

fn heading(l: &str) -> Option<(usize, &str)> {
    let t = l.trim_start();
    let n = t.len() - t.trim_start_matches('#').len();
    if !(1..=6).contains(&n) || indent(l) > 3 {
        return None;
    }
    let r = &t[n..];
    (r.is_empty() || r.starts_with(' ')).then(|| {
        let r = r.trim();
        let cut = r.trim_end_matches('#');
        (n, if cut.len() < r.len() && (cut.is_empty() || cut.ends_with(' ')) { cut.trim_end() } else { r })
    })
}

fn fence(l: &str) -> Option<(char, usize, &str)> {
    let t = l.trim_start();
    let c = t.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = t.len() - t.trim_start_matches(c).len();
    (n >= 3 && indent(l) < 4 && !(c == '`' && t[n..].contains('`'))).then(|| (c, n, t[n..].trim()))
}

/// The cells of a table row.
fn cells(l: &str) -> Vec<String> {
    let t = l.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = if t.ends_with('|') && !t.ends_with("\\|") { &t[..t.len() - 1] } else { t };
    let (mut v, mut cur, mut code, mut escaped) = (Vec::new(), String::new(), false, false);
    for c in t.chars() {
        match c {
            '|' if escaped => {
                cur.pop();
                cur.push('|');
            }
            '|' if !code => {
                v.push(cur.trim().to_string());
                cur.clear();
            }
            _ => {
                code ^= c == '`' && !escaped;
                cur.push(c);
            }
        }
        escaped = c == '\\' && !escaped;
    }
    v.push(cur.trim().to_string());
    v
}

/// The alignments that the line below a table's head gives.
fn columns(l: &str) -> Option<Vec<&'static str>> {
    if !l.contains('-') || !l.contains('|') && !l.contains(':') {
        return None;
    }
    cells(l)
        .iter()
        .map(|c| {
            let (a, b) = (c.starts_with(':'), c.ends_with(':'));
            let mid = c.trim_matches(':');
            (!mid.is_empty() && mid.chars().all(|c| c == '-')).then_some(match (a, b) {
                (true, true) => " style=\"text-align:center\"",
                (false, true) => " style=\"text-align:right\"",
                _ => "",
            })
        })
        .collect()
}

/// Whether a line ends the paragraph before it.
fn breaks(l: &str) -> bool {
    l.trim().is_empty() || heading(l).is_some() || fence(l).is_some() || rule(l) || l.trim_start().starts_with('>') || item(l).is_some_and(|i| i.0.is_none_or(|n| n == 1) && !l[i.1.min(l.len())..].trim().is_empty())
}

/// Blocks of lines; paragraphs of `tight` lists have no element.
fn blocks(out: &mut String, lines: &[&str], refs: &Refs, depth: u8, tight: bool) {
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if l.trim().is_empty() {
            i += 1;
        } else if depth > 40 {
            escape(out, l);
            i += 1;
        } else if let Some((c, n, _)) = fence(l) {
            let pad = indent(l);
            out.push_str("<pre><code>");
            i += 1;
            while i < lines.len() && !fence(lines[i]).is_some_and(|f| f.0 == c && f.1 >= n && f.2.is_empty()) {
                let k = indent(lines[i]).min(pad);
                escape(out, &lines[i][k..]);
                out.push('\n');
                i += 1;
            }
            out.push_str("</code></pre>");
            i += 1;
        } else if indent(l) >= 4 {
            out.push_str("<pre><code>");
            let mut wait = 0;
            while i < lines.len() && (indent(lines[i]) >= 4 || lines[i].trim().is_empty()) {
                if lines[i].trim().is_empty() {
                    wait += 1;
                } else {
                    out.push_str(&"\n".repeat(std::mem::take(&mut wait)));
                    escape(out, &lines[i][4..]);
                    out.push('\n');
                }
                i += 1;
            }
            out.push_str("</code></pre>");
        } else if let Some((n, t)) = heading(l) {
            out.push_str(&format!("<h{n}>"));
            inline(out, t, refs, 0);
            out.push_str(&format!("</h{n}>"));
            i += 1;
        } else if rule(l) {
            out.push_str("<hr>");
            i += 1;
        } else if l.trim_start().starts_with('>') {
            let mut inner = Vec::new();
            // Lines that go on without the mark belong to it too.
            while i < lines.len() && (lines[i].trim_start().starts_with('>') || !inner.is_empty() && !breaks(lines[i])) {
                let t = lines[i].trim_start();
                let t = t.strip_prefix('>').unwrap_or(t);
                inner.push(t.strip_prefix(' ').unwrap_or(t));
                i += 1;
            }
            out.push_str("<blockquote>");
            blocks(out, &inner, refs, depth + 1, false);
            out.push_str("</blockquote>");
        } else if let Some(first) = item(l) {
            i = list(out, lines, i, first, refs, depth);
        } else if l.trim_start().starts_with('<') && l.trim_start()[1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!')) {
            // HTML as it is, up to an empty line.
            while i < lines.len() && !lines[i].trim().is_empty() {
                out.push_str(lines[i]);
                out.push('\n');
                i += 1;
            }
        } else if let Some(align) = lines.get(i + 1).and_then(|n| columns(n)).filter(|a| l.contains('|') && cells(l).len() == a.len()) {
            out.push_str("<table><thead><tr>");
            let row = |out: &mut String, l: &str, tag: &str| {
                let c = cells(l);
                for (k, a) in align.iter().enumerate() {
                    out.push_str(&format!("<{tag}{a}>"));
                    inline(out, c.get(k).map_or("", |c| c), refs, 0);
                    out.push_str(&format!("</{tag}>"));
                }
            };
            row(out, l, "th");
            out.push_str("</tr></thead><tbody>");
            i += 2;
            while i < lines.len() && !breaks(lines[i]) {
                out.push_str("<tr>");
                row(out, lines[i], "td");
                out.push_str("</tr>");
                i += 1;
            }
            out.push_str("</tbody></table>");
        } else {
            let from = i;
            let mut under = None;
            i += 1;
            while i < lines.len() {
                let t = lines[i].trim();
                if !t.is_empty() && indent(lines[i]) < 4 && (t.chars().all(|c| c == '=') || t.chars().all(|c| c == '-')) {
                    under = Some(if t.starts_with('=') { "h1" } else { "h2" });
                    break;
                }
                if breaks(lines[i]) {
                    break;
                }
                i += 1;
            }
            let text: Vec<String> = lines[from..i]
                .iter()
                .enumerate()
                .map(|(k, l)| {
                    let last = k + 1 == i - from;
                    let t = l.trim_start();
                    // Two spaces at the end, or a backslash, break the line.
                    if !last && (t.ends_with("  ") || t.ends_with('\\')) { format!("{}\u{1}", t.trim_end().trim_end_matches('\\')) } else { t.trim_end().to_string() }
                })
                .collect();
            let tag = under.unwrap_or(if tight { "" } else { "p" });
            if !tag.is_empty() {
                out.push_str(&format!("<{tag}>"));
            }
            inline(out, &text.join("\n"), refs, 0);
            if !tag.is_empty() {
                out.push_str(&format!("</{tag}>"));
            }
            i += under.is_some() as usize;
        }
    }
}

/// A list from line `i` on; returns the line after it.
fn list(out: &mut String, lines: &[&str], i: usize, first: (Option<u32>, usize), refs: &Refs, depth: u8) -> usize {
    let numbered = first.0.is_some();
    let mark = |l: &str| l.trim_start().chars().find(|c| !c.is_ascii_digit());
    let kind = mark(lines[i]);
    let mut items: Vec<Vec<&str>> = Vec::new();
    let mut i = i;
    let mut loose = false;
    while i < lines.len() {
        let l = lines[i];
        let Some((n, wide)) = item(l).filter(|x| x.0.is_some() == numbered && mark(l) == kind && !rule(l)) else { break };
        let _ = n;
        let mut inner = vec![l.get(wide..).unwrap_or("")];
        i += 1;
        let mut empty = false;
        while i < lines.len() {
            let l = lines[i];
            if l.trim().is_empty() {
                empty = true;
                inner.push("");
            } else if indent(l) >= wide.min(indent(lines[i]).max(wide)) && indent(l) >= wide {
                loose |= empty && item(l).is_none();
                empty = false;
                inner.push(&l[wide..]);
            } else if !empty && !breaks(l) && item(l).is_none() {
                // A paragraph that goes on.
                inner.push(l.trim_start());
            } else {
                break;
            }
            i += 1;
        }
        loose |= empty && lines.get(i).is_some_and(|l| item(l).is_some_and(|x| x.0.is_some() == numbered && mark(l) == kind));
        items.push(inner);
    }
    out.push_str(&match first.0 {
        Some(1) => "<ol>".to_string(),
        Some(n) => format!("<ol start=\"{n}\">"),
        None => "<ul>".into(),
    });
    for mut inner in items {
        out.push_str("<li>");
        let task = [("[ ] ", "\u{2610} "), ("[x] ", "\u{2611} "), ("[X] ", "\u{2611} ")].into_iter().find_map(|(k, s)| Some((inner[0].strip_prefix(k)?, s)));
        if let Some((rest, sign)) = task {
            out.push_str(sign);
            inner[0] = rest;
        }
        blocks(out, &inner, refs, depth + 1, !loose);
        out.push_str("</li>");
    }
    out.push_str(if numbered { "</ol>" } else { "</ul>" });
    i
}

/// Text with emphasis, code, links and pictures.
fn inline(out: &mut String, t: &str, refs: &Refs, depth: u8) {
    let c: Vec<char> = t.chars().collect();
    let text = |a: usize, b: usize| c[a..b].iter().collect::<String>();
    let mut i = 0;
    while i < c.len() {
        let at = |k: usize| c.get(k).copied().unwrap_or('\0');
        match c[i] {
            '\u{1}' => out.push_str("<br>"),
            '\\' if at(i + 1).is_ascii_punctuation() => {
                i += 1;
                escape(out, &at(i).to_string());
            }
            '`' => {
                let n = c[i..].iter().take_while(|c| **c == '`').count();
                // The next run of as many.
                let mut k = i + n;
                let end = loop {
                    let Some(p) = c[k.min(c.len())..].iter().position(|c| *c == '`').map(|p| k + p) else { break None };
                    let m = c[p..].iter().take_while(|c| **c == '`').count();
                    if m == n {
                        break Some(p);
                    }
                    k = p + m;
                };
                match end {
                    Some(e) => {
                        let s = text(i + n, e).replace(['\n', '\u{1}'], " ");
                        let s = if s.len() > 2 && s.starts_with(' ') && s.ends_with(' ') && !s.trim().is_empty() { &s[1..s.len() - 1] } else { &s };
                        out.push_str("<code>");
                        escape(out, s);
                        out.push_str("</code>");
                        i = e + n;
                    }
                    None => {
                        escape(out, &text(i, i + n));
                        i += n;
                    }
                }
                continue;
            }
            '!' | '[' if depth < 8 && (c[i] == '[' || at(i + 1) == '[') => {
                let image = c[i] == '!';
                let from = i + image as usize + 1;
                if let Some((end, to)) = link(&c, from, refs) {
                    let name = text(from, end.0);
                    if image {
                        out.push_str("<img src=\"");
                        escape(out, &to);
                        out.push_str("\" alt=\"");
                        escape(out, &name);
                        out.push_str("\">");
                    } else {
                        out.push_str("<a href=\"");
                        escape(out, &to);
                        out.push_str("\">");
                        inline(out, &name, refs, depth + 1);
                        out.push_str("</a>");
                    }
                    i = end.1;
                    continue;
                }
                out.push(c[i]);
            }
            '<' => {
                // An address, or HTML as it is.
                let end = c[i..].iter().position(|c| *c == '>').map(|p| i + p);
                let inner = end.map(|e| text(i + 1, e)).unwrap_or_default();
                let address = !inner.contains(char::is_whitespace) && (inner.contains("://") || inner.starts_with("mailto:") || inner.contains('@') && !inner.contains('='));
                if address {
                    out.push_str(if inner.contains(':') { "<a href=\"" } else { "<a href=\"mailto:" });
                    escape(out, &inner);
                    out.push_str("\">");
                    escape(out, &inner);
                    out.push_str("</a>");
                } else if end.is_some() && inner.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!')) {
                    out.push('<');
                    out.push_str(&inner);
                    out.push('>');
                } else {
                    out.push_str("&lt;");
                    i += 1;
                    continue;
                }
                i = end.unwrap_or(i) + 1;
                continue;
            }
            m @ ('*' | '_' | '~') if depth < 16 => {
                let n = c[i..].iter().take_while(|c| **c == m).count();
                let before = if i > 0 { c[i - 1] } else { ' ' };
                let opens = !at(i + n).is_whitespace() && at(i + n) != '\0' && (m != '_' || !before.is_alphanumeric());
                let want = if m == '~' { if n == 2 { 2 } else { 0 } } else { n.min(3) };
                let end = (opens && want > 0).then(|| closing(&c, i + n, m, want)).flatten();
                match end {
                    Some(e) => {
                        escape(out, &text(i, i + n - want));
                        let (a, b) = match (m, want) {
                            ('~', _) => ("<del>", "</del>"),
                            (_, 1) => ("<em>", "</em>"),
                            (_, 2) => ("<strong>", "</strong>"),
                            _ => ("<strong><em>", "</em></strong>"),
                        };
                        out.push_str(a);
                        inline(out, &text(i + n, e), refs, depth + 1);
                        out.push_str(b);
                        i = e + want;
                    }
                    None => {
                        escape(out, &text(i, i + n));
                        i += n;
                    }
                }
                continue;
            }
            // Entities stay what they are.
            '&' => {
                let end = c[i..].iter().take(32).position(|c| *c == ';');
                let name = end.map(|e| text(i + 1, i + e)).unwrap_or_default();
                if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '#') { out.push('&') } else { out.push_str("&amp;") }
            }
            'h' if c[i..].starts_with(&['h', 't', 't', 'p']) && (i == 0 || !c[i - 1].is_alphanumeric()) && depth == 0 => {
                // Addresses by themselves.
                let mut e = i + c[i..].iter().position(|c| c.is_whitespace() || matches!(c, '<' | '\u{1}')).unwrap_or(c.len() - i);
                while e > i && matches!(c[e - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | '"' | '\'' | '*' | '_') {
                    e -= 1;
                }
                let s = text(i, e);
                if s.starts_with("http://") && s.len() > 7 || s.starts_with("https://") && s.len() > 8 {
                    out.push_str("<a href=\"");
                    escape(out, &s);
                    out.push_str("\">");
                    escape(out, &s);
                    out.push_str("</a>");
                    i = e;
                    continue;
                }
                out.push('h');
            }
            x => escape(out, &x.to_string()),
        }
        i += 1;
    }
}

/// Where emphasis that was opened with `n` marks ends.
fn closing(c: &[char], from: usize, m: char, n: usize) -> Option<usize> {
    let mut k = from;
    while k < c.len() {
        match c[k] {
            '\\' => k += 2,
            '`' => {
                let r = c[k..].iter().take_while(|c| **c == '`').count();
                let end = (k + r..c.len()).find(|&p| c[p] == '`' && c[p - 1] != '`' && c[p..].iter().take_while(|c| **c == '`').count() == r);
                k = end.map_or(k, |e| e) + r;
            }
            x if x == m => {
                let r = c[k..].iter().take_while(|c| **c == m).count();
                let after = c.get(k + r).copied().unwrap_or(' ');
                let ends = !c[k - 1].is_whitespace() && (m != '_' || !after.is_alphanumeric());
                if ends && (r == n || r > n && n < 3 && r != 2) {
                    return Some(k + r - n);
                }
                k += r;
            }
            _ => k += 1,
        }
    }
    None
}

/// A link whose text starts at `from`: the end of the text and of all of it,
/// and where it leads.
fn link(c: &[char], from: usize, refs: &Refs) -> Option<((usize, usize), String)> {
    let mut nest = 1;
    let mut k = from;
    while k < c.len() && nest > 0 {
        match c[k] {
            '\\' => k += 1,
            '[' => nest += 1,
            ']' => nest -= 1,
            _ => {}
        }
        k += 1;
    }
    if nest > 0 {
        return None;
    }
    let end = k - 1;
    let name: String = c[from..end].iter().collect();
    let known = |n: &str| refs.iter().find(|r| r.0 == n.to_lowercase()).map(|r| r.1.clone());
    match c.get(k) {
        Some('(') => {
            let mut nest = 1;
            let mut e = k + 1;
            while e < c.len() && nest > 0 {
                match c[e] {
                    '(' => nest += 1,
                    ')' => nest -= 1,
                    _ => {}
                }
                e += 1;
            }
            if nest > 0 {
                return None;
            }
            let inner: String = c[k + 1..e - 1].iter().collect();
            let inner = inner.trim();
            // A title may follow the address.
            let to = match inner.strip_prefix('<').and_then(|i| i.split_once('>')) {
                Some((a, _)) => a.to_string(),
                None => inner.split_whitespace().next().unwrap_or("").to_string(),
            };
            Some(((end, e), to))
        }
        Some('[') => {
            let e = c[k + 1..].iter().position(|c| *c == ']')? + k + 1;
            let n: String = c[k + 1..e].iter().collect();
            known(if n.is_empty() { &name } else { &n }).map(|t| ((end, e + 1), t))
        }
        _ => known(&name).map(|t| ((end, k), t)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(t: &str) -> String {
        let h = to_html(t);
        h[h.find("<body>").unwrap() + 6..h.find("</body>").unwrap()].to_string()
    }

    #[test]
    fn blocks_and_text() {
        assert_eq!(html("# Title #\n\ntext *a* **b** `c<d` \\*\ngoes on"), "<h1>Title</h1><p>text <em>a</em> <strong>b</strong> <code>c&lt;d</code> *\ngoes on</p>");
        assert_eq!(html("- a\n- b\n  1. c\n  2. d\n"), "<ul><li>a</li><li>b<ol><li>c</li><li>d</li></ol></li></ul>");
        assert_eq!(html("```rs\nlet a = 1 < 2;\n```\n> quote\n> more\n\n---"), "<pre><code>let a = 1 &lt; 2;\n</code></pre><blockquote><p>quote\nmore</p></blockquote><hr>");
        assert_eq!(html("| a | b |\n|---|--:|\n| 1 | 2 |"), "<table><thead><tr><th>a</th><th style=\"text-align:right\">b</th></tr></thead><tbody><tr><td>1</td><td style=\"text-align:right\">2</td></tr></tbody></table>");
        assert_eq!(html("[x](http://a.b \"t\") ![i](p.png) [r] snake_case_name ***c***\n\n[r]: /there"), "<p><a href=\"http://a.b\">x</a> <img src=\"p.png\" alt=\"i\"> <a href=\"/there\">r</a> snake_case_name <strong><em>c</em></strong></p>");
        assert_eq!(html("Head\n====\n- [x] done\n\n- [ ] not"), "<h1>Head</h1><ul><li>\u{2611} <p>done</p></li><li>\u{2610} <p>not</p></li></ul>");
    }

    #[test]
    fn odd_input_ends() {
        for t in ["*", "**a", "[a](b", "`", "- ", "1.", ">", "|", "```", "a\\", "<", "![", "_a_b_", "~~x~~ ~y~", "    code", "#", "- a\n\n\n- b", "&amp; &x"] {
            html(t);
            html(&t.repeat(50));
        }
    }
}
