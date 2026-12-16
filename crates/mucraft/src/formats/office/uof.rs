//! Documents in the Unified Office Format of China (GB/T 20916-2007):
//! texts (`.uot`), spreadsheets (`.uos`) and presentations (`.uop`), each
//! one XML file whose elements have Chinese names.

use super::book::{self, Book, Look, Sheet, Value};
use super::deck::{paragraph, Bullet, Deck, Lines, Run};
use super::dom::{Dom, El};
use super::package::Package;
use super::word::{self, emu, hex, Cell, Chars, Float, Line, LineHeight, Para, Row, Section, Spot, TabStop, Table, Word};
use crate::util::base64_decode;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

pub fn is_uof(head: &str) -> bool {
    head.contains("schemas.uof.org") && head.contains(":UOF")
}

pub enum Made {
    Text(Package),
    Sheets(Package),
    Slides(Package),
}

struct Uof<'a> {
    /// Styles, lists, pictures and shapes by the names of their elements
    /// and their identifiers.
    ids: HashMap<(&'a str, &'a str), El<'a>>,
    /// The targets of links, by what they start from.
    links: HashMap<&'a str, &'a str>,
    /// Points to a unit.
    unit: f32,
}

fn color(s: &str) -> Option<[u8; 3]> {
    let v = u32::from_str_radix(s.trim().strip_prefix('#')?, 16).ok().filter(|_| s.trim().len() == 7)?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn on(e: Option<El>) -> Option<bool> {
    e.map(|e| !matches!(e.attr("值").unwrap_or("true"), "false" | "0"))
}

/// A number in an attribute or in the text of an element.
fn num(e: El, name: &str) -> Option<f32> {
    let v = if name.is_empty() { e.text().trim().trim_end_matches('%').parse::<f32>().ok() } else { e.num::<f32>(name) };
    v.filter(|v| v.is_finite() && v.abs() < 1e6)
}

fn align(s: &str) -> &'static str {
    match s {
        "center" => "center",
        "right" => "right",
        "justified" | "justify" => "both",
        "distributed" | "distribute" => "distribute",
        _ => "left",
    }
}

fn numbering(kind: &str) -> &'static str {
    match kind {
        "upper-roman" => "upperRoman",
        "lower-roman" => "lowerRoman",
        "upper-letter" => "upperLetter",
        "lower-letter" => "lowerLetter",
        k if k.contains("chinese") => "chineseCounting",
        _ => "decimal",
    }
}

impl<'a> Uof<'a> {
    fn new(root: El<'a>) -> Uof<'a> {
        let mut u = Uof { ids: HashMap::new(), links: HashMap::new(), unit: 72.0 };
        for set in root.elements().filter(|e| matches!(e.name(), "式样集" | "对象集" | "链接集")) {
            for e in set.elements().flat_map(|e| if e.name().ends_with('集') { e.elements().collect() } else { vec![e] }) {
                if let Some(id) = e.attr("标识符") {
                    u.ids.entry((e.name(), id)).or_insert(e);
                }
                if let (Some(from), Some(to)) = (e.attr("链源"), e.attr("目标")) {
                    u.links.insert(from, to);
                }
            }
        }
        let unit = root.find("度量单位").map(|e| e.text()).unwrap_or_default();
        u.unit = match unit.trim() {
            "cm" => 72.0 / 2.54,
            "mm" => 72.0 / 25.4,
            "pt" => 1.0,
            _ => 72.0,
        };
        u
    }

    /// A length in points.
    fn len(&self, e: El, name: &str) -> Option<f32> {
        num(e, name).map(|v| v * self.unit)
    }

    fn style(&self, kind: &'static str, id: Option<&'a str>) -> Option<El<'a>> {
        self.ids.get(&(kind, id?)).copied()
    }

    // --- texts -----------------------------------------------------------

    /// What a `句属性` or a style says of characters. `seen`: the elements
    /// that were asked before, as styles may refer to each other in circles.
    fn chars(&self, e: El<'a>, c: &mut Chars, seen: &mut Vec<u32>) {
        if seen.contains(&e.key()) || seen.len() > 64 {
            return;
        }
        seen.push(e.key());
        // What its style says, and that one's base.
        for a in ["基式样引用", "式样引用"] {
            if let Some(s) = self.style("句式样", e.attr(a)) {
                self.chars(s, c, seen);
            } else if let Some(s) = self.style("段落式样", e.attr(a)) {
                self.para_chars(s, c, seen);
            }
        }
        for k in e.elements() {
            let value = k.attr("类型").or_else(|| k.attr("值")).unwrap_or("");
            match k.name() {
                "字体" => {
                    if let Some(v) = num(k, "字号").filter(|v| *v > 0.0) {
                        c.size = v.min(1000.0);
                    }
                    if let Some(v) = num(k, "相对字号").filter(|v| *v > 0.0) {
                        c.size = (c.size * v / 100.0).clamp(1.0, 1000.0);
                    }
                    let font = |a: &str| {
                        let id = k.attr(a).filter(|i| !i.is_empty() && !i.starts_with('+'))?;
                        let name = self.style("字体声明", Some(id)).and_then(|f| f.attr("名称")).unwrap_or(id);
                        Some(name.split(',').next()?.trim_matches(['\'', ' ', '"']).to_string())
                    };
                    if let Some(f) = font("西文字体引用") {
                        c.font = f;
                    }
                    if let Some(f) = font("中文字体引用") {
                        c.east = f;
                    }
                    if let Some(v) = k.attr("颜色") {
                        c.color = color(v);
                    }
                }
                "粗体" => c.bold = on(Some(k)) == Some(true),
                "斜体" => c.italic = on(Some(k)) == Some(true),
                "下划线" => c.underline = match value { "none" | "" => "", "double" => "double", "wave" => "wave", "dotted" => "dotted", "dash" => "dash", _ => "single" },
                "删除线" => (c.strike, c.double_strike) = (!matches!(value, "none" | "" | "double"), value == "double"),
                "上下标" => c.vert = match value { "sup" | "super" => 1, "sub" => -1, _ => 0 },
                "隐藏文字" => c.hidden = on(Some(k)) == Some(true),
                "字符间距" => c.spacing = num(k, "").unwrap_or(0.0).clamp(-100.0, 500.0),
                "突出显示" => c.back = k.attr("颜色").and_then(color),
                "填充" => c.back = k.child("颜色").and_then(|k| color(&k.text())),
                _ => {}
            }
        }
    }

    /// The characters that a paragraph's style gives.
    fn para_chars(&self, e: El<'a>, c: &mut Chars, seen: &mut Vec<u32>) {
        if seen.contains(&e.key()) || seen.len() > 64 {
            return;
        }
        seen.push(e.key());
        for a in ["基式样引用", "式样引用"] {
            if let Some(s) = self.style("段落式样", e.attr(a)) {
                self.para_chars(s, c, seen);
            }
        }
        if let Some(k) = e.child("句属性") {
            self.chars(k, c, seen);
        }
    }

    /// A distance before or after a paragraph, or at its sides.
    fn gap(&self, e: Option<El<'a>>, size: f32) -> Option<f32> {
        let e = e?;
        if let Some(v) = e.child("绝对值").or_else(|| e.child("绝对")).and_then(|v| self.len(v, "值")) {
            return Some(v.clamp(-3000.0, 3000.0));
        }
        // Counted in characters or lines.
        e.child("相对值").or_else(|| e.child("相对")).and_then(|v| num(v, "值")).map(|v| (v * size).clamp(-3000.0, 3000.0))
    }

    fn para(&self, e: El<'a>, p: &mut Para, size: f32, seen: &mut Vec<u32>) {
        if seen.contains(&e.key()) || seen.len() > 64 {
            return;
        }
        seen.push(e.key());
        for a in ["基式样引用", "式样引用"] {
            let id = e.attr(a);
            if let Some(s) = self.style("段落式样", id) {
                self.para(s, p, size, seen);
                if a == "式样引用" {
                    p.style = id.unwrap_or("").into();
                }
            }
        }
        for k in e.elements() {
            match k.name() {
                "对齐" => p.align = align(k.attr("水平对齐").unwrap_or("")),
                "缩进" => {
                    if let Some(v) = self.gap(k.child("左"), size) {
                        p.left = v;
                    }
                    if let Some(v) = self.gap(k.child("右"), size) {
                        p.right = v;
                    }
                    if let Some(v) = self.gap(k.child("首行"), size) {
                        p.first = v;
                    }
                }
                "行距" => {
                    let v = num(k, "值").filter(|v| *v > 0.0);
                    p.line = match (k.attr("类型").unwrap_or(""), v) {
                        ("fixed", Some(v)) => LineHeight::Exactly((v * self.unit).clamp(1.0, 1500.0)),
                        ("at-least", Some(v)) => LineHeight::AtLeast((v * self.unit).clamp(1.0, 1500.0)),
                        ("line-space", Some(v)) => LineHeight::AtLeast((size * 1.2 + v * self.unit).clamp(1.0, 1500.0)),
                        (_, Some(v)) => LineHeight::Times(v.clamp(0.1, 20.0)),
                        _ => p.line,
                    };
                }
                "段间距" => {
                    if let Some(v) = self.gap(k.child("段前距"), size) {
                        p.before = v.max(0.0);
                    }
                    if let Some(v) = self.gap(k.child("段后距"), size) {
                        p.after = v.max(0.0);
                    }
                }
                "与下段同页" => p.keep_next = on(Some(k)) == Some(true),
                "段中不分页" => p.keep_lines = on(Some(k)) == Some(true),
                "段前分页" => p.page_break_before = on(Some(k)) == Some(true),
                "孤行控制" => p.widow = num(k, "").is_some_and(|v| v > 0.0),
                "大纲级别" => p.outline = num(k, "").unwrap_or(0.0).clamp(0.0, 9.0) as u8,
                "边框" => p.borders = { let b = self.borders(k); [b[0], b[1], b[2], b[3], None] },
                "填充" => p.shade = k.child("颜色").and_then(|k| color(&k.text())),
                "制表位设置" => {
                    for t in k.elements() {
                        if let Some(at) = self.len(t, "位置").filter(|v| *v > 0.0) {
                            p.tabs.push(TabStop { at, align: match t.attr("类型") { Some("center") => "center", Some("right") => "right", Some("decimal") => "decimal", _ => "left" }, leader: match t.attr("前导符") { Some("1" | "." | "dot") => "dot", _ => "" } });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Lines around something: top, right, bottom, left.
    fn borders(&self, e: El<'a>) -> [Option<Line>; 4] {
        ["上", "右", "下", "左"].map(|n| {
            let k = e.child(n)?;
            let kind = match k.attr("类型").unwrap_or("none") { "none" | "" => return None, "double" => "double", "dotted" | "dot" => "dotted", "dash" | "dashed" => "dashed", _ => "single" };
            let width = self.len(k, "宽度").unwrap_or(0.75).clamp(0.25, 30.0);
            Some(Line { kind, width, color: k.attr("颜色").and_then(color).unwrap_or([0; 3]), space: self.len(k, "边距").unwrap_or(0.0).clamp(0.0, 31.0) })
        })
    }

    /// The label of a paragraph in a list, with the characters it is in and
    /// the indents and the tab of its level.
    #[allow(clippy::type_complexity)]
    fn label(&self, e: El<'a>, counts: &mut HashMap<&'a str, Vec<u32>>) -> Option<(String, Option<El<'a>>, Option<f32>, Option<f32>)> {
        let i = e.child("自动编号信息")?;
        let id = i.attr("编号引用")?;
        let levels: Vec<El> = self.style("自动编号", Some(id))?.elements().filter(|l| l.name() == "级别").collect();
        let at = |v: &El| v.num::<usize>("级别值").unwrap_or(0);
        let base = levels.iter().map(at).min().unwrap_or(0);
        let level = i.num::<usize>("编号级别").unwrap_or(base).saturating_sub(base).min(9);
        let l = *levels.iter().find(|l| at(l) - base == level)?;
        let n = counts.entry(id).or_default();
        n.resize(level + 1, 0);
        let start = l.child("起始编号").and_then(|s| num(s, "")).unwrap_or(1.0) as u32;
        n[level] = if n[level] == 0 || i.attr("重新编号") == Some("true") { i.num("起始编号").unwrap_or(start) } else { n[level] + 1 };
        let text = match l.child("项目符号") {
            Some(b) => b.text(),
            None => {
                let mut t = l.child("编号格式表示").map(|t| t.text()).unwrap_or_default();
                for (k, v) in n.iter().enumerate().rev() {
                    let kind = levels.iter().find(|l| at(l) - base == k).and_then(|l| l.child("编号格式")).map(|f| f.text()).unwrap_or_default();
                    t = t.replace(&format!("%{}", k + 1), &super::props::number((*v).max(1) as i32, numbering(kind.trim())));
                }
                t
            }
        };
        let indent = l.child("缩进");
        let left = indent.and_then(|i| self.gap(i.child("左"), 10.0));
        let first = indent.and_then(|i| self.gap(i.child("首行"), 10.0));
        Some((text, l.child("符号字体"), left, first)).filter(|t| !t.0.trim().is_empty())
    }

    /// The bytes of a picture.
    fn picture(&self, id: &str) -> Option<Vec<u8>> {
        let o = self.ids.get(&("其他对象", id))?;
        Some(base64_decode(&o.child("数据")?.text())).filter(|d| d.len() > 8)
    }
}

// --- text documents --------------------------------------------------------------

struct Texts<'d, 'a> {
    u: &'d Uof<'a>,
    w: Word,
    counts: HashMap<&'a str, Vec<u32>>,
    z: u32,
    last: Option<El<'a>>,
}

impl<'a> Texts<'_, 'a> {
    fn blocks(&mut self, e: El<'a>, depth: u32) {
        if depth > 30 {
            return;
        }
        for k in e.elements() {
            match k.name() {
                "段落" => self.paragraph(k, depth),
                "文字表" => self.table(k, depth),
                "分节" => {
                    let p = k.child("节属性");
                    if let Some(before) = self.last.take() {
                        let s = self.section(before, depth);
                        self.w.section(&s);
                    }
                    self.last = p;
                    self.blocks(k, depth + 1);
                }
                _ => {}
            }
        }
    }

    fn section(&mut self, e: El<'a>, depth: u32) -> Section {
        let u = self.u;
        let mut s = Section { margin: [72.0, 72.0, 72.0, 72.0], ..Section::default() };
        (s.width, s.height) = (595.3, 841.9);
        if let Some(p) = e.child("纸张") {
            let named = match p.attr("纸型").unwrap_or("") { "A3" => (841.9, 1190.6), "A5" => (419.5, 595.3), "B5" => (515.9, 728.5), "letter" | "Letter" => (612.0, 792.0), _ => (595.3, 841.9) };
            (s.width, s.height) = (u.len(p, "宽度").filter(|v| *v > 36.0).unwrap_or(named.0), u.len(p, "高度").filter(|v| *v > 36.0).unwrap_or(named.1));
        }
        if e.child("纸张方向").is_some_and(|d| d.text().trim() == "landscape") && s.width < s.height {
            std::mem::swap(&mut s.width, &mut s.height);
        }
        if let Some(m) = e.child("页边距") {
            s.margin = ["上", "右", "下", "左"].map(|n| u.len(m, n).unwrap_or(72.0).clamp(0.0, 2000.0));
        }
        let far = |n: &str| e.child(n).and_then(|p| u.len(p, "距边界")).map(|v| v.clamp(0.0, 1000.0));
        (s.header, s.footer) = (far("页眉位置").unwrap_or(36.0), far("页脚位置").unwrap_or(36.0));
        s.title = on(e.child("首页页眉页脚不同")) == Some(true);
        self.w.even_odd |= on(e.child("奇偶页页眉页脚不同")) == Some(true);
        if let Some(n) = e.child("页码设置") {
            s.number_format = numbering(n.attr("格式").unwrap_or(""));
            s.first_number = n.num::<i32>("起始编号").filter(|n| *n > 1);
        }
        if let Some(c) = e.child("分栏") {
            let widths: Vec<(f32, f32)> = c.elements().filter(|c| c.name() == "栏").map(|c| (u.len(c, "宽度").unwrap_or(0.0), u.len(c, "间距").unwrap_or(18.0))).collect();
            let n = c.child("栏数").and_then(|n| num(n, "")).unwrap_or(widths.len() as f32).clamp(1.0, 20.0) as usize;
            if n > 1 {
                let room = s.width - s.margin[1] - s.margin[3];
                s.columns = if widths.len() == n && widths.iter().all(|w| w.0 > 1.0) { widths } else { vec![((room - 18.0 * (n - 1) as f32) / n as f32, 18.0); n] };
            }
        }
        s.start = match e.child("节类型").map(|t| t.text()).unwrap_or_default().trim() { "continuous" => "continuous", "even-page" => "evenPage", "odd-page" => "oddPage", "new-column" => "nextColumn", _ => "nextPage" };
        for (n, footer) in [("页眉", false), ("页脚", true)] {
            let Some(h) = e.child(n) else { continue };
            for (k, which) in ["首页", "偶数页", "奇数页"].iter().enumerate() {
                if let Some(t) = h.child(&format!("{which}{n}")) {
                    self.w.open();
                    self.blocks(t, depth + 1);
                    let t = self.w.close();
                    let id = self.w.header(&t, footer);
                    *(if footer { &mut s.footers[k] } else { &mut s.headers[k] }) = Some(id);
                }
            }
        }
        s
    }

    fn paragraph(&mut self, e: El<'a>, depth: u32) {
        let u = self.u;
        let (mut c, mut p) = (Chars { font: "Times New Roman".into(), size: 10.5, ..Chars::default() }, Para::default());
        let props = e.child("段落属性");
        if let Some(k) = props {
            u.para_chars(k, &mut c, &mut Vec::new());
            u.para(k, &mut p, c.size, &mut Vec::new());
            if let Some((text, font, left, first)) = u.label(k, &mut self.counts) {
                let mut own = c.clone();
                if let Some(f) = font {
                    u.chars(f, &mut own, &mut Vec::new());
                }
                if left.is_some() || p.left == 0.0 {
                    p.left = left.unwrap_or(21.0);
                    p.first = first.unwrap_or(-21.0);
                }
                self.w.text(&own, &text);
                self.w.text(&c, "\t");
            }
        }
        // What a field showed last is not wanted.
        let mut skip = false;
        let mut linked = 0;
        for k in e.elements() {
            match k.name() {
                "域开始" => {
                    let code = match k.attr("类型").unwrap_or("") { "page" | "PAGE" => "PAGE", "numpages" | "NUMPAGES" => "NUMPAGES", _ => "" };
                    if !code.is_empty() {
                        self.w.field(&c, code, "1");
                        skip = true;
                    }
                }
                "域结束" => skip = false,
                "句" if !skip => self.run(k, &c, depth, &mut linked),
                _ => {}
            }
        }
        for _ in 0..linked {
            self.w.end_link();
        }
        self.w.para(&p, &c);
    }

    fn run(&mut self, e: El<'a>, base: &Chars, depth: u32, linked: &mut u32) {
        let u = self.u;
        let mut c = base.clone();
        if let Some(k) = e.child("句属性") {
            u.chars(k, &mut c, &mut Vec::new());
        }
        for k in e.elements() {
            match k.name() {
                "文本串" => self.w.text(&c, &k.text()),
                "空格符" => self.w.text(&c, &" ".repeat(k.num::<usize>("个数").unwrap_or(1).min(1000))),
                "制表符" => self.w.text(&c, "\t"),
                "换行符" => self.w.text(&c, "\n"),
                "分页符" => self.w.break_to("page"),
                "分栏符" => self.w.break_to("column"),
                "区域开始" => {
                    if let Some(to) = k.attr("标识符").and_then(|i| u.links.get(i)) {
                        self.w.link(to);
                        *linked += 1;
                    } else if let Some(n) = k.attr("名称").filter(|_| k.attr("类型") == Some("bookmark")) {
                        self.w.bookmark(n);
                    }
                }
                "区域结束" => {
                    if *linked > 0 && k.attr("标识符引用").is_some_and(|i| u.links.contains_key(i)) {
                        self.w.end_link();
                        *linked -= 1;
                    }
                }
                "脚注" | "尾注" => {
                    self.w.open();
                    self.blocks(k, depth + 1);
                    let t = self.w.close();
                    self.w.note(&c, &t, k.name() == "尾注");
                }
                "锚点" => self.anchor(k, depth),
                _ => {}
            }
        }
    }

    /// A picture or a shape in a text.
    fn anchor(&mut self, e: El<'a>, depth: u32) {
        let u = self.u;
        let Some(id) = e.child("图形").and_then(|g| g.attr("图形引用")).or_else(|| e.attr("图形引用")) else { return };
        let p = e.child("锚点属性").unwrap_or(e);
        let size = |n: &str| p.child(n).and_then(|v| u.len(v, "")).or_else(|| u.len(p, n));
        let shape = u.ids.get(&("图形", id)).copied();
        let own = |n: &str| shape.and_then(|s| s.find(n)).and_then(|v| u.len(v, ""));
        let (w, h) = (size("宽度").or_else(|| own("宽度")), size("高度").or_else(|| own("高度")));
        let data = u.picture(id).or_else(|| u.picture(shape?.attr("其他对象")?));
        let natural = data.as_ref().and_then(|d| super::super::image_doc::natural_size(d));
        let (w, h) = (w.or(natural.map(|n| n.0)).unwrap_or(100.0).clamp(0.0, 5000.0), h.or(natural.map(|n| n.1)).unwrap_or(60.0).clamp(0.0, 5000.0));
        let drawing = match (data, shape) {
            (Some(d), _) => {
                let id = self.w.media(d);
                Word::picture(id, w, h, [0.0; 4], 0.0)
            }
            (None, Some(s)) => {
                self.w.open();
                if let Some(t) = s.child("文本内容") {
                    self.blocks(t, depth + 1);
                }
                let t = self.w.close();
                let mut x = format!("<wsp><spPr><xfrm><off x=\"0\" y=\"0\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>", emu(w), emu(h));
                u.look(s, &mut x, &mut |_| None);
                let _ = write!(x, "</spPr><txbx><txbxContent>{t}</txbxContent></txbx><bodyPr/></wsp>");
                x
            }
            _ => return,
        };
        if e.attr("类型") == Some("inline") {
            self.w.inline(w, h, &drawing);
            return;
        }
        let at = |n: &str| {
            let d = p.child("位置").and_then(|l| l.child(n));
            let from = match d.and_then(|d| d.attr("相对于")) { Some("page") => "page", Some("margin") => "margin", Some("column") => "column", Some("paragraph") => "paragraph", _ => if n == "水平" { "column" } else { "paragraph" } };
            let v = d.and_then(|d| d.child("绝对")).and_then(|a| u.len(a, "值"));
            let side = d.and_then(|d| d.child("相对")).and_then(|a| a.attr("值"));
            let spot = match (v, side) {
                (Some(v), _) => Spot::At(v),
                (_, Some("center")) => Spot::Align("center"),
                (_, Some("right")) => Spot::Align("right"),
                (_, Some("bottom")) => Spot::Align("bottom"),
                _ => Spot::At(0.0),
            };
            (from, spot)
        };
        let wrap = match p.child("绕排").and_then(|w| w.attr("绕排方式")) { Some("square" | "tight" | "through") => "Square", Some("top-bottom") => "TopAndBottom", _ => "None" };
        self.z += 1;
        let behind = p.child("绕排").and_then(|w| w.attr("绕排方式")) == Some("behindtext");
        self.w.float(w, h, &Float { across: at("水平"), down: at("垂直"), wrap, dist: [0.0, 9.0, 0.0, 9.0], behind, z: self.z }, &drawing);
    }

    fn table(&mut self, e: El<'a>, depth: u32) {
        let u = self.u;
        let props = e.child("文字表属性");
        let style = u.style("文字表式样", props.and_then(|p| p.attr("式样引用")));
        let get = |n: &str| props.and_then(|p| p.child(n)).or_else(|| style.and_then(|s| s.child(n)));
        let mut grid: Vec<Option<f32>> = get("列宽集").into_iter().flat_map(|c| c.elements()).filter(|c| c.name() == "列宽").map(|c| u.len(c, "").filter(|v| *v > 0.5)).collect();
        let pad = get("默认单元格边距").map_or([0.0, 5.4, 0.0, 5.4], |m| ["上", "右", "下", "左"].map(|n| u.len(m, n).unwrap_or(0.0).clamp(0.0, 200.0)));
        let rows: Vec<El> = e.elements().filter(|r| r.name() == "行").collect();
        let span = |c: &El, n: &str| c.child("单元格属性").and_then(|p| p.child(n)).and_then(|s| num(s, "值")).unwrap_or(1.0).clamp(1.0, 1000.0) as usize;
        let count = rows.iter().map(|r| r.elements().filter(|c| c.name() == "单元格").map(|c| span(&c, "跨列")).sum::<usize>()).max().unwrap_or(0);
        if count == 0 || depth > 8 {
            return;
        }
        grid.resize(count.max(grid.len()).min(1000), None);
        // Columns without a width share what is left of an A4 page.
        let known: f32 = grid.iter().flatten().sum();
        let open = grid.iter().filter(|g| g.is_none()).count().max(1) as f32;
        let grid: Vec<f32> = grid.iter().map(|g| g.unwrap_or(((451.0 - known) / open).max(20.0))).collect();
        // Cells that go on below the first: rows left and columns.
        let mut below: HashMap<usize, (usize, usize)> = HashMap::new();
        let mut out = Vec::new();
        for r in rows {
            let mut cells = Vec::new();
            let mut at = 0;
            let mut list = r.elements().filter(|c| c.name() == "单元格");
            while at < grid.len() {
                if let Some((left, cols)) = below.get(&at).copied() {
                    cells.push(Cell { width: grid[at..(at + cols).min(grid.len())].iter().sum(), span: cols, merge: Some(false), ..Cell::default() });
                    if left > 1 { below.insert(at, (left - 1, cols)) } else { below.remove(&at) };
                    at += cols;
                    continue;
                }
                let Some(c) = list.next() else { break };
                let (cols, deep) = (span(&c, "跨列").min(grid.len() - at), span(&c, "跨行"));
                if deep > 1 {
                    below.insert(at, (deep - 1, cols));
                }
                let p = c.child("单元格属性");
                self.w.open();
                self.blocks(c, depth + 1);
                let content = self.w.close();
                let own = |n: &str| p.and_then(|p| p.child(n));
                cells.push(Cell {
                    width: grid[at..at + cols].iter().sum(),
                    span: cols,
                    merge: (deep > 1).then_some(true),
                    borders: own("边框").map(|b| u.borders(b)).unwrap_or_default(),
                    shade: own("填充").and_then(|f| f.child("颜色")).and_then(|k| color(&k.text())),
                    valign: match own("垂直对齐方式").map(|v| v.text()).unwrap_or_default().trim() { "center" => "center", "bottom" => "bottom", _ => "" },
                    content,
                    ..Cell::default()
                });
                at += cols;
            }
            let p = r.child("表行属性");
            let h = p.and_then(|p| p.child("高度"));
            let height = h.and_then(|h| u.len(h, "固定值").map(|v| (v, true)).or_else(|| u.len(h, "最小值").map(|v| (v, false)))).filter(|h| h.0 > 0.0);
            out.push(Row { cells, height, header: on(p.and_then(|p| p.child("表头行"))) == Some(true), cant_split: on(p.and_then(|p| p.child("跨页"))) == Some(false) });
        }
        let align = match get("对齐").map(|a| a.text()).unwrap_or_default().trim() { "center" => "center", "right" => "right", _ => "" };
        self.w.table(&Table { rows: out, grid, align, pad, indent: get("左缩进").and_then(|i| u.len(i, "")).unwrap_or(0.0), ..Table::default() });
    }
}

// --- drawings ----------------------------------------------------------------------

/// The shape of DrawingML for the name of one.
fn preset(name: &str) -> &'static str {
    match name.to_lowercase().replace([' ', '-'], "").as_str() {
        "椭圆" | "ellipse" | "oval" | "circle" => "ellipse",
        "圆角矩形" | "roundedrectangle" | "roundrectangle" => "roundRect",
        "平行四边形" | "parallelogram" => "parallelogram",
        "梯形" | "trapezoid" => "trapezoid",
        "菱形" | "diamond" => "diamond",
        "八边形" | "octagon" => "octagon",
        "六边形" | "hexagon" => "hexagon",
        "五边形" | "regularpentagon" | "pentagon" => "pentagon",
        "等腰三角形" | "isocelestriangle" | "isoscelestriangle" | "triangle" => "triangle",
        "直角三角形" | "righttriangle" => "rtTriangle",
        "十字形" | "cross" => "plus",
        "立方体" | "cube" => "cube",
        "圆柱形" | "can" => "can",
        "心形" | "heart" => "heart",
        "笑脸" | "smileyface" => "smileyFace",
        "右箭头" | "rightarrow" => "rightArrow",
        "左箭头" | "leftarrow" => "leftArrow",
        "上箭头" | "uparrow" => "upArrow",
        "下箭头" | "downarrow" => "downArrow",
        "左右箭头" | "leftrightarrow" => "leftRightArrow",
        "五角星" | "5pointstar" | "star5" => "star5",
        "直线" | "线" | "line" | "直线连接符" => "line",
        "肘形连接符" | "elbowconnector" => "bentConnector3",
        _ => "rect",
    }
}

impl<'a> Uof<'a> {
    /// The outline, the fill and the line of a `图形`.
    fn look(&self, e: El<'a>, x: &mut String, media: &mut dyn FnMut(Vec<u8>) -> Option<String>) {
        let p = e.child("预定义图形");
        let a = p.and_then(|p| p.child("属性"));
        let name = p.and_then(|p| p.child("名称")).map(|n| n.text()).unwrap_or_default();
        let _ = write!(x, "<prstGeom prst=\"{}\"/>", preset(name.trim()));
        self.fill(a.and_then(|a| a.child("填充")), x, media);
        let kind = a.and_then(|a| a.child("线型")).map(|t| t.text()).unwrap_or_default();
        let pen = a.and_then(|a| a.child("线颜色")).and_then(|c| color(&c.text()));
        let width = a.and_then(|a| a.child("线粗细")).and_then(|w| num(w, ""));
        match kind.trim() {
            "none" | "" if pen.is_none() => x.push_str("<ln><noFill/></ln>"),
            "none" => x.push_str("<ln><noFill/></ln>"),
            k => {
                let dash = if k.contains("dash") { "<prstDash val=\"dash\"/>" } else if k.contains("dot") { "<prstDash val=\"sysDot\"/>" } else { "" };
                let _ = write!(x, "<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill>{dash}", emu(width.unwrap_or(0.0).clamp(0.75, 100.0)), hex(pen.unwrap_or([0; 3])));
                for (n, t) in [("前端箭头", "headEnd"), ("后端箭头", "tailEnd")] {
                    if a.and_then(|a| a.child(n)).and_then(|s| s.child("式样")).is_some_and(|s| s.text().trim() != "none") {
                        let _ = write!(x, "<{t} type=\"triangle\"/>");
                    }
                }
                x.push_str("</ln>");
            }
        }
    }

    fn fill(&self, f: Option<El<'a>>, x: &mut String, media: &mut dyn FnMut(Vec<u8>) -> Option<String>) {
        if let Some(k) = f.and_then(|f| f.child("颜色")).and_then(|k| color(&k.text())) {
            let _ = write!(x, "<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(k));
        } else if let Some(g) = f.and_then(|f| f.child("渐变")) {
            let c = |n: &str| g.attr(n).and_then(color).unwrap_or([255; 3]);
            let angle = g.num::<f32>("渐变方向").unwrap_or(0.0).rem_euclid(360.0);
            let _ = write!(x, "<gradFill><gsLst><gs pos=\"0\"><srgbClr val=\"{}\"/></gs><gs pos=\"100000\"><srgbClr val=\"{}\"/></gs></gsLst><lin ang=\"{}\"/></gradFill>", hex(c("起始色")), hex(c("终止色")), ((90.0 + angle) % 360.0 * 60_000.0) as i64);
        } else if let Some(id) = f.and_then(|f| f.child("图片")).and_then(|p| self.picture(p.attr("图形引用")?)).and_then(media) {
            let _ = write!(x, "<blipFill><blip r:embed=\"{id}\"/><stretch><fillRect/></stretch></blipFill>");
        } else {
            x.push_str("<noFill/>");
        }
    }
}

// --- presentations -------------------------------------------------------------------

fn slides(u: &Uof, root: El) -> Option<Package> {
    let show = root.child("演示文稿")?;
    let sizes: HashMap<&str, (f32, f32)> = show
        .find("页面设置集")
        .into_iter()
        .flat_map(|s| s.elements())
        .filter_map(|p| {
            let k = p.child("纸张")?;
            let (w, h) = (u.len(k, "宽度")?.clamp(36.0, 10_000.0), u.len(k, "高度")?.clamp(36.0, 10_000.0));
            let wide = p.child("纸张方向").is_some_and(|d| d.text().trim() == "landscape");
            Some((p.attr("标识符")?, if wide && w < h { (h, w) } else { (w, h) }))
        })
        .collect();
    let body = show.child("主体")?;
    let masters: HashMap<&str, El> = body.child("母版集").into_iter().flat_map(|m| m.elements()).filter(|m| m.attr("类型") == Some("slide")).filter_map(|m| Some((m.attr("标识符")?, m))).collect();
    let list: Vec<El> = body.child("幻灯片集")?.elements().filter(|s| s.name() == "幻灯片").take(5000).collect();
    let size = |s: &El| s.attr("母版引用").and_then(|m| masters.get(m)).and_then(|m| sizes.get(m.attr("页面设置引用")?)).copied().unwrap_or((720.0, 540.0));
    let mut d = Deck::new(size(list.first()?).0, size(list.first()?).1);
    let mut known: HashMap<String, String> = HashMap::new();
    for s in list {
        let master = s.attr("母版引用").and_then(|m| masters.get(m)).copied();
        let mut x = String::new();
        let mut back = String::new();
        let ground = s.child("背景").filter(|b| b.elements().next().is_some()).or_else(|| master.and_then(|m| m.child("背景")));
        if ground.is_some() {
            u.fill(ground, &mut back, &mut |data| Some(d.media(data)));
        }
        for (e, own) in master.map(|m| (m, false)).into_iter().chain([(s, true)]) {
            for a in e.elements().filter(|a| a.name() == "锚点") {
                // A master's placeholders only show where things go.
                if a.attr("缩略图") == Some("true") || !own && a.attr("占位符").is_some_and(|p| !p.is_empty()) {
                    continue;
                }
                let Some(id) = a.attr("图形引用") else { continue };
                let v = |n: &str| u.len(a, n).unwrap_or(0.0);
                let at = [v("x坐标"), v("y坐标"), v("宽度"), v("高度")];
                shape(u, id, at, &mut d, &mut known, &mut x);
            }
        }
        d.page(&back, &x, Some(size(&s)), s.attr("显示") != Some("false"));
    }
    Some(d.finish())
}

fn shape(u: &Uof, id: &str, [x, y, w, h]: [f32; 4], d: &mut Deck, known: &mut HashMap<String, String>, out: &mut String) {
    if w < 0.0 || h < 0.0 {
        return;
    }
    let e = u.ids.get(&("图形", id)).copied();
    let turn = e.and_then(|e| e.find("旋转角度")).and_then(|t| num(t, "")).unwrap_or(0.0);
    let flip = |k: &str| e.is_some_and(|e| e.elements().any(|f| f.name() == "翻转" && f.attr("方向") == Some(k)) && preset_of(e) == "line") as u8;
    let place = format!("<xfrm rot=\"{}\" flipH=\"{}\" flipV=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>", (turn.rem_euclid(360.0) * 60_000.0) as i64, flip("x"), flip("y"), emu(x), emu(y), emu(w), emu(h));
    // By its own name, or by that of the shape that shows it.
    let picture = e.and_then(|e| e.attr("其他对象")).filter(|p| u.ids.contains_key(&("其他对象", *p))).unwrap_or(id);
    if let Some(data) = known.get(picture).cloned().or_else(|| u.picture(picture).map(|p| d.media(p))) {
        known.insert(picture.into(), data.clone());
        let _ = write!(out, "<pic><blipFill><blip r:embed=\"{data}\"/><stretch><fillRect/></stretch></blipFill><spPr>{place}<prstGeom prst=\"rect\"/></spPr></pic>");
        return;
    }
    let Some(e) = e else { return };
    let _ = write!(out, "<sp><spPr>{place}");
    u.look(e, out, &mut |data| Some(d.media(data)));
    out.push_str("</spPr>");
    if let Some(t) = e.child("文本内容") {
        let side = |n: &str, v: f32| emu(u.len(t, n).unwrap_or(v).clamp(0.0, 1000.0));
        let anchor = match t.attr("垂直对齐") { Some("middle" | "center") => "ctr", Some("bottom") => "b", _ => "t" };
        let _ = write!(out, "<txBody><bodyPr lIns=\"{}\" rIns=\"{}\" tIns=\"{}\" bIns=\"{}\" anchor=\"{anchor}\" wrap=\"{}\"/>", side("左边距", 7.2), side("右边距", 7.2), side("上边距", 3.6), side("下边距", 3.6), if t.attr("自动换行") == Some("false") { "none" } else { "square" });
        let mut counts = HashMap::new();
        let mut any = false;
        for p in t.elements().filter(|p| p.name() == "段落") {
            any = true;
            let (mut c, mut look) = (Chars { font: "Arial".into(), size: 18.0, ..Chars::default() }, Para::default());
            let props = p.child("段落属性");
            let mut bullet = None;
            if let Some(k) = props {
                u.para_chars(k, &mut c, &mut Vec::new());
                u.para(k, &mut look, c.size, &mut Vec::new());
                if let Some((text, font, left, first)) = u.label(k, &mut counts) {
                    let mut own = Chars { size: 100.0, ..c.clone() };
                    if let Some(f) = font {
                        u.chars(f, &mut own, &mut Vec::new());
                    }
                    (look.left, look.first) = (left.unwrap_or(look.left.max(18.0)), first.unwrap_or(-18.0));
                    bullet = Some(Bullet { text, number: None, font: own.font, color: own.color, size: (own.size / 100.0).clamp(0.1, 4.0) });
                }
            }
            let mut runs = Vec::new();
            for r in p.elements().filter(|r| r.name() == "句") {
                let mut c = c.clone();
                if let Some(k) = r.child("句属性") {
                    u.chars(k, &mut c, &mut Vec::new());
                }
                let mut s = String::new();
                for k in r.elements() {
                    match k.name() {
                        "文本串" => s.push_str(&k.text().replace("<number>", &(d.len() + 1).to_string())),
                        "空格符" => s.extend(std::iter::repeat_n(' ', k.num::<usize>("个数").unwrap_or(1).min(1000))),
                        "制表符" => s.push('\t'),
                        "换行符" => s.push('\n'),
                        _ => {}
                    }
                }
                if !s.is_empty() {
                    runs.push((run(&c), s));
                }
            }
            let lines = Lines {
                align: match look.align { "center" => "ctr", "right" => "r", "both" | "distribute" => "just", _ => "l" },
                left: look.left,
                right: look.right,
                first: look.first,
                line: match look.line { LineHeight::Times(v) => v, LineHeight::Exactly(v) | LineHeight::AtLeast(v) => -v },
                before: -look.before,
                after: -look.after,
                bullet: bullet.filter(|_| !runs.is_empty()),
                ..Lines::default()
            };
            paragraph(out, &lines, &runs, &run(&c));
        }
        out.push_str(if any { "</txBody>" } else { "<p/></txBody>" });
    }
    out.push_str("</sp>");
}

fn preset_of(e: El) -> &'static str {
    e.child("预定义图形").and_then(|p| p.child("名称")).map_or("rect", |n| preset(n.text().trim()))
}

fn run(c: &Chars) -> Run {
    Run {
        font: c.font.clone(),
        east: c.east.clone(),
        size: c.size,
        bold: c.bold,
        italic: c.italic,
        underline: !c.underline.is_empty(),
        strike: c.strike || c.double_strike,
        color: c.color,
        rise: c.vert as f32 * 0.33,
        spacing: c.spacing,
        ..Run::default()
    }
}

// --- spreadsheets ----------------------------------------------------------------------

fn sheets(u: &Uof, root: El) -> Option<Package> {
    let show = root.child("电子表格")?;
    let mut b = Book::new(Look::default());
    b.base1904 = on(show.find("日期系统-1904")) == Some(true) && show.find("日期系统-1904").is_some();
    let mut looks: HashMap<&str, u32> = HashMap::new();
    for s in show.child("主体")?.elements().filter(|s| s.name() == "工作表").take(1000) {
        let mut sheet = Sheet::new(s.attr("名称").unwrap_or("Sheet"));
        sheet.hidden = s.attr("隐藏") == Some("true");
        if let Some(p) = s.find("页面设置") {
            page(u, p, &mut sheet.page);
        }
        let Some(body) = s.child("工作表内容") else { continue };
        let mut look = |b: &mut Book, id: Option<&str>| {
            let Some((id, e)) = id.and_then(|i| Some((i, u.ids.get(&("单元格式样", i)).copied()?))) else { return 0 };
            if let Some(n) = looks.get(id) {
                return *n;
            }
            let n = b.look(&cell_look(u, e, 0));
            looks.insert(e.attr("标识符").unwrap_or(""), n);
            n
        };
        let (mut col, mut row) = (0u32, 0u32);
        for e in body.elements() {
            match e.name() {
                "列" => {
                    let first = e.num::<u32>("列号").unwrap_or(col + 1).clamp(1, 16384) - 1;
                    let last = (first + e.num::<u32>("跨度").unwrap_or(1).clamp(1, 16384) - 1).min(16383);
                    sheet.columns.push(book::Column { first, last, width: u.len(e, "列宽").filter(|w| *w > 0.0).map(|w| -w), hidden: e.attr("隐藏") == Some("true"), style: 0 });
                    col = last + 1;
                }
                "行" => {
                    row = e.num::<u32>("行号").unwrap_or(row + 1).clamp(1, 1_048_576);
                    let many = e.num::<u32>("跨度").unwrap_or(1).clamp(1, 10_000);
                    let mut c = 0u32;
                    let cells: Vec<El> = e.elements().filter(|c| c.name() == "单元格").collect();
                    // Empty cells at the end of a row need no place.
                    let used = cells.iter().rposition(|c| c.elements().next().is_some() || c.attr("合并列数").is_some()).map_or(0, |i| i + 1);
                    for k in 0..many {
                        let r = sheet.rows.entry(row - 1 + k).or_default();
                        (r.height, r.hidden) = (num(e, "行高").filter(|h| *h > 0.0), e.attr("隐藏") == Some("true"));
                    }
                    for k in &cells[..used] {
                        c = k.num::<u32>("列号").unwrap_or(c + 1).clamp(1, 16384);
                        let style = look(&mut b, k.attr("式样引用"));
                        sheet.set(row - 1, c - 1, value(*k), style);
                        let (over, down) = (k.num::<u32>("合并列数").unwrap_or(0).min(16384 - c), k.num::<u32>("合并行数").unwrap_or(0).min(1_000_000));
                        if over + down > 0 {
                            sheet.merges.push([row - 1, c - 1, row - 1 + down, c - 1 + over]);
                        }
                    }
                    row += many - 1;
                }
                "锚点" => {
                    let v = |n: &str| u.len(e, n).unwrap_or(0.0);
                    let at = [v("x坐标"), v("y坐标"), v("宽度"), v("高度")];
                    let id = e.attr("图形引用").unwrap_or("");
                    let picture = u.ids.get(&("图形", id)).and_then(|g| g.attr("其他对象")).unwrap_or(id);
                    if let Some(p) = u.picture(picture) {
                        let m = b.media(p);
                        let _ = write!(sheet.drawing, "{}", book::place(at[0], at[1], at[2], at[3], &format!("<pic><blipFill><blip r:embed=\"{m}\"/><stretch><fillRect/></stretch></blipFill><spPr><prstGeom prst=\"rect\"/></spPr></pic>")));
                    }
                }
                _ => {}
            }
        }
        b.sheets.push(sheet);
    }
    (!b.sheets.is_empty()).then(|| b.finish())
}

fn page(u: &Uof, p: El, out: &mut book::Page) {
    if let Some(k) = p.child("纸张") {
        if let (Some(w), Some(h)) = (u.len(k, "宽度"), u.len(k, "高度")) {
            if w > 36.0 && h > 36.0 {
                out.size = Some((w, h));
            }
        }
    }
    out.landscape = p.child("纸张方向").is_some_and(|d| d.text().trim() == "landscape");
    if let Some(s) = p.child("缩放").and_then(|s| num(s, "")) {
        out.scale = s.clamp(10.0, 400.0) as u32;
    }
    if let Some(m) = p.child("页边距") {
        for (k, n) in ["上", "右", "下", "左"].iter().enumerate() {
            if let Some(v) = u.len(m, n) {
                out.margin[k] = v.clamp(0.0, 2000.0);
            }
        }
    }
    for h in p.elements().filter(|h| h.name() == "页眉页脚") {
        let place = h.attr("位置").unwrap_or("");
        let t: String = h.elements().filter(|p| p.name() == "段落").map(|p| p.elements().filter(|r| r.name() == "句").flat_map(|r| r.elements()).filter(|t| t.name() == "文本串").map(|t| t.text()).collect::<String>()).collect::<Vec<_>>().join("\n");
        if !t.is_empty() {
            let code = if place.ends_with("left") { "&L" } else if place.ends_with("right") { "&R" } else { "&C" };
            let to = if place.starts_with("footer") { &mut out.footer } else { &mut out.header };
            let _ = write!(to, "{code}{}", t.replace('&', "&&"));
        }
    }
}

fn value(c: El) -> Value {
    let Some(d) = c.child("数据") else { return Value::Blank };
    let shown: String = d.elements().filter(|k| k.name() == "句").flat_map(|k| k.elements()).filter_map(|k| match k.name() { "文本串" => Some(k.text()), "空格符" => Some(" ".repeat(k.num::<usize>("个数").unwrap_or(1).min(1000))), "换行符" => Some("\n".into()), _ => None }).collect();
    let raw = d.attr("数据数值");
    let n = raw.and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
    match (d.attr("数据类型").unwrap_or("text"), n) {
        ("text", _) => Value::Text(shown),
        ("boolean", _) => Value::Bool(matches!(raw, Some("true" | "1"))),
        ("error", _) => Value::Text(shown),
        // The text is what the cell showed.
        (_, Some(v)) if shown.is_empty() => Value::Num(v),
        (_, Some(v)) => Value::Shown(v, shown),
        _ => Value::Text(if shown.is_empty() { raw.unwrap_or("").into() } else { shown }),
    }
}

fn cell_look<'a>(u: &Uof<'a>, e: El<'a>, depth: u32) -> Look {
    let base = e.attr("基式样引用").filter(|i| Some(*i) != e.attr("标识符") && depth < 10).and_then(|i| u.ids.get(&("单元格式样", i)).copied());
    let mut l = base.map_or_else(Look::default, |b| cell_look(u, b, depth + 1));
    if let Some(f) = e.child("字体格式") {
        let mut c = Chars { font: l.font.name.clone(), size: l.font.size, bold: l.font.bold, italic: l.font.italic, color: l.font.color, ..Chars::default() };
        u.chars(f, &mut c, &mut Vec::new());
        l.font = book::Font { name: c.font, size: c.size, bold: c.bold, italic: c.italic, underline: !c.underline.is_empty() && c.underline != "double", double_underline: c.underline == "double", strike: c.strike, color: c.color, script: c.vert };
    }
    if let Some(a) = e.child("对齐格式") {
        let t = |n: &str| a.child(n).map(|v| v.text().trim().to_string()).unwrap_or_default();
        l.across = match t("水平对齐方式").as_str() { "left" => "left", "center" => "center", "right" => "right", "fill" => "fill", "justify" | "justified" => "justify", "distributed" => "distributed", "center-across-selection" => "centerContinuous", _ => "" };
        l.down = match t("垂直对齐方式").as_str() { "top" => "top", "center" => "center", "justify" => "justify", _ => "" };
        l.wrap = a.child("自动换行").is_some() && on(a.child("自动换行")) == Some(true);
        l.shrink = a.child("缩小字体填充").is_some() && on(a.child("缩小字体填充")) == Some(true);
        l.indent = a.attr("缩进").or_else(|| a.child("缩进").and_then(|i| i.attr("值"))).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0).clamp(0.0, 15.0) as u8;
        let turn = a.child("文字旋转角度").and_then(|v| num(v, "")).unwrap_or(0.0).clamp(-90.0, 90.0);
        l.turn = if turn < 0.0 { (90.0 - turn) as u8 } else { turn as u8 };
    }
    if let Some(f) = e.child("数字格式").and_then(|f| f.attr_text("格式码")) {
        l.format = f.into_owned();
    }
    if let Some(b) = e.child("边框") {
        l.borders = u.borders(b).map(|b| b.map(|b| (match (b.kind, b.width) { ("double", _) => "double", ("dotted", _) => "dotted", ("dashed", _) => "dashed", (_, w) if w > 2.0 => "thick", (_, w) if w > 1.0 => "medium", _ => "thin" }, b.color)));
    }
    if let Some(k) = e.child("填充").and_then(|f| f.child("颜色").map(|k| k.text()).or_else(|| f.child("图案").and_then(|p| p.attr("前景色")).map(str::to_string))).and_then(|k| color(&k)) {
        l.fill = Some(k);
    }
    l
}

// --- the file ----------------------------------------------------------------------------

pub fn read(data: Vec<u8>) -> Option<Made> {
    let dom = Dom::parse(data);
    let root = dom.root();
    let u = Uof::new(root);
    let about = |n: &str| root.child("元数据").and_then(|m| m.child(n)).map(|t| t.text()).unwrap_or_default();
    if root.child("电子表格").is_some() {
        return sheets(&u, root).map(Made::Sheets);
    }
    if root.child("演示文稿").is_some() {
        return slides(&u, root).map(Made::Slides);
    }
    let mut t = Texts { u: &u, w: Word::new(), counts: HashMap::new(), z: 0, last: None };
    (t.w.title, t.w.author) = (about("标题"), about("创建者"));
    let mut seen = HashSet::new();
    for f in u.ids.iter().filter(|k| k.0 .0 == "字体声明").map(|k| *k.1) {
        let kind = match f.attr("字体族").unwrap_or("") { "Roman" => "roman", "Swiss" => "swiss", "Modern" => "modern", _ => continue };
        let name = f.attr("名称").unwrap_or("").split(',').next().unwrap_or("").trim_matches(['\'', ' ', '"']).to_string();
        if seen.insert(name.clone()) {
            t.w.fonts.push((name, kind));
        }
    }
    if let Some(b) = root.child("文字处理").and_then(|b| b.child("主体")) {
        t.blocks(b, 0);
    }
    let last = match t.last.take() {
        Some(e) => t.section(e, 0),
        None => Section { width: 595.3, height: 841.9, ..Section::default() },
    };
    Some(Made::Text(t.w.finish(&last)))
}

#[cfg(test)]
mod tests {
    use super::super::super::AnyDocument;

    fn open(kind: &str, rest: &str) -> AnyDocument {
        let x = format!("<?xml version='1.0' encoding='UTF-8'?><uof:UOF xmlns:uof='http://schemas.uof.org/cn/2003/uof' uof:mimetype='vnd.uof.{kind}'>{rest}</uof:UOF>");
        AnyDocument::from_bytes(x.into_bytes(), "").unwrap()
    }

    #[test]
    fn texts_sheets_and_slides() {
        let styles = "<uof:式样集><uof:自动编号集><uof:自动编号 uof:标识符='n'><uof:级别 uof:级别值='1'><uof:编号格式>upper-roman</uof:编号格式><uof:编号格式表示>%1)</uof:编号格式表示></uof:级别></uof:自动编号></uof:自动编号集><uof:段落式样 uof:标识符='a' uof:基式样引用='b'/><uof:段落式样 uof:标识符='b' uof:基式样引用='a'/></uof:式样集>";
        let p = |t: &str| format!("<uof:段落><uof:段落属性 uof:式样引用='a'><uof:自动编号信息 uof:编号引用='n' uof:编号级别='1'/></uof:段落属性><uof:句><uof:文本串>{t}</uof:文本串><uof:空格符 uof:个数='2'/><uof:文本串>!</uof:文本串></uof:句></uof:段落>");
        let d = open("text", &format!("{styles}<uof:文字处理><uof:公用处理规则><uof:度量单位>cm</uof:度量单位></uof:公用处理规则><uof:主体><uof:分节><uof:节属性><uof:纸张 uof:宽度='10' uof:高度='20'/><uof:页边距 uof:上='1' uof:下='1' uof:左='1' uof:右='1'/></uof:节属性></uof:分节>{}{}</uof:主体></uof:文字处理>", p("one"), p("two")));
        let (w, h) = d.page_size(0);
        assert!((w - 283.5).abs() < 1.0 && (h - 567.0).abs() < 1.0, "{w} {h}");
        let t = d.text(0);
        assert!(t.contains("I)") && t.contains("one  !") && t.contains("II)"), "{t}");

        let d = open("spreadsheet", "<uof:式样集><uof:单元格式样 uof:标识符='c'><uof:数字格式 uof:格式码='0.00%'/></uof:单元格式样></uof:式样集><uof:电子表格><uof:主体><uof:工作表 uof:名称='S'><uof:工作表内容><uof:行 uof:行号='2'><uof:单元格 uof:列号='3'><uof:数据 uof:数据类型='text'><uof:句><uof:文本串>rate</uof:文本串></uof:句></uof:数据></uof:单元格><uof:单元格 uof:式样引用='c'><uof:数据 uof:数据类型='number' uof:数据数值='0.125'/></uof:单元格></uof:行></uof:工作表内容></uof:工作表></uof:主体></uof:电子表格>");
        assert!(d.text(0).contains("rate") && d.text(0).contains("12.50%"), "{}", d.text(0));

        let d = open("presentation", "<uof:对象集><uof:图形 uof:标识符='g'><uof:文本内容><uof:段落><uof:句><uof:文本串>page &lt;number&gt;</uof:文本串></uof:句></uof:段落></uof:文本内容></uof:图形></uof:对象集><uof:演示文稿><uof:公用处理规则><uof:度量单位>mm</uof:度量单位><uof:页面设置集><uof:页面设置 uof:标识符='P'><uof:纸张 uof:宽度='254' uof:高度='127'/></uof:页面设置></uof:页面设置集></uof:公用处理规则><uof:主体><uof:母版集><uof:母版 uof:类型='slide' uof:标识符='M' uof:页面设置引用='P'/></uof:母版集><uof:幻灯片集><uof:幻灯片 uof:母版引用='M'/><uof:幻灯片 uof:母版引用='M'><uof:锚点 uof:x坐标='10' uof:y坐标='10' uof:宽度='100' uof:高度='30' uof:图形引用='g'/></uof:幻灯片></uof:幻灯片集></uof:主体></uof:演示文稿>");
        assert_eq!((d.page_count(), d.page_size(0)), (2, (720.0, 360.0)));
        assert_eq!(d.text(1).trim(), "page 2");
    }
}
