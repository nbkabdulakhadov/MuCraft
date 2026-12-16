//! The contents of a Hangul document as OWPML has them (KS X 6101): lists
//! of shapes of characters and paragraphs, and sections of text.

use super::super::cfb::is_cfb;
use super::super::dom::{Child, Dom, El};
use super::super::legacy::equation::{self, Language};
use super::super::package::Package;
use super::super::word::{emu, hex, Cell, Chars, Float, Line, LineHeight, Para, Row, Section, Spot, TabStop, Table, Word};
use crate::geom::Matrix;
use std::collections::HashMap;
use std::fmt::Write;

/// What a document consists of.
pub struct Parts<'a> {
    pub head: &'a Dom,
    pub sections: &'a [Dom],
    /// Pages behind the text, by their names.
    pub masters: &'a HashMap<String, Dom>,
    /// The bytes of a picture or an object.
    pub file: &'a dyn Fn(&str) -> Option<Vec<u8>>,
    pub title: String,
    pub author: String,
}

#[derive(Clone, Default)]
struct Letters {
    chars: Chars,
}

#[derive(Clone, Copy, PartialEq)]
enum Pitch {
    /// Of the size of the characters.
    Share(f32),
    Fixed(f32),
    Between(f32),
    Least(f32),
}

#[derive(Clone)]
struct Shape<'a> {
    para: Para,
    pitch: Pitch,
    /// "NONE", "OUTLINE", "NUMBER" or "BULLET", with its list and level.
    head: (&'a str, u32, usize),
}

#[derive(Clone, Default)]
struct Frame {
    /// Top, right, bottom, left.
    sides: [Option<Line>; 4],
    color: Option<[u8; 3]>,
    /// A fill as DrawingML has it.
    fill: String,
}

struct Level<'a> {
    start: u32,
    format: &'a str,
    text: String,
    /// Distance to the text, in shares of the size or in points.
    gap: (bool, f32),
    hang: bool,
    letters: Option<u32>,
}

struct Reader<'a> {
    w: Word,
    parts: &'a Parts<'a>,
    letters: HashMap<u32, Letters>,
    shapes: HashMap<u32, Shape<'a>>,
    frames: HashMap<u32, Frame>,
    lists: HashMap<u32, Vec<Level<'a>>>,
    bullets: HashMap<u32, (char, Level<'a>)>,
    counts: HashMap<u32, [u32; 10]>,
    outline: u32,
    sect: Section,
    /// Paragraphs of headers and footers for odd and even pages, and a
    /// page number with its place.
    heads: [[String; 2]; 2],
    number: Option<(&'a str, &'a str, &'a str)>,
    hidden: [bool; 3],
    master: String,
    /// Something is in the section already.
    begun: bool,
    /// Still on its first page, as far as is known.
    first_page: bool,
    width: f32,
    /// Captions and tables that come after the open paragraph.
    later: Vec<String>,
    note: Option<bool>,
    links: usize,
    media: HashMap<String, u32>,
    depth: u32,
    /// Paragraphs take no room; their text is put this far down the page.
    thin: bool,
    low: f32,
}

/// HWPUNIT, of which 7200 are an inch.
fn unit(e: El, n: &str) -> f32 {
    e.num::<f64>(n).map_or(0.0, |v| if v > 2_147_483_647.0 { v - 4_294_967_296.0 } else { v } as f32 / 100.0)
}

fn color(v: Option<&str>) -> Option<[u8; 3]> {
    let v = v?.strip_prefix('#')?;
    let v = u32::from_str_radix(v.get(v.len().checked_sub(6)?..)?, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn line(e: Option<El>) -> Option<Line> {
    let e = e?;
    let width = e.attr("width").and_then(|w| w.split_whitespace().next()?.parse::<f32>().ok()).unwrap_or(0.1) * 72.0 / 25.4;
    let kind = match e.attr("type")? {
        "NONE" => return None,
        "DASH" | "LONG_DASH" | "DASH_DOT" | "DASH_DOT_DOT" => "dashed",
        "DOT" | "CIRCLE" => "dotted",
        "DOUBLE_SLIM" | "SLIM_THICK" | "THICK_SLIM" | "SLIM_THICK_SLIM" => "double",
        _ => "single",
    };
    let width = if kind == "double" { width / 3.0 } else { width };
    Some(Line { kind, width: width.max(0.25), color: color(e.attr("color")).unwrap_or([0; 3]), space: 0.0 })
}

/// A number in one of the formats.
pub fn number(n: u32, format: &str) -> String {
    const SYLLABLES: &str = "가나다라마바사아자차카타파하";
    const JAMO: &str = "ㄱㄴㄷㄹㅁㅂㅅㅇㅈㅊㅋㅌㅍㅎ";
    const HANJA: [&str; 10] = ["", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    const HANGUL: [&str; 10] = ["", "일", "이", "삼", "사", "오", "육", "칠", "팔", "구"];
    let pick = |s: &str| s.chars().nth((n.max(1) as usize - 1) % s.chars().count()).map(|c| c.to_string()).unwrap_or_default();
    let after = |from: u32, count: u32| if (1..=count).contains(&n) { char::from_u32(from + n - 1).map(|c| c.to_string()) } else { None };
    let plain = || n.to_string();
    let words = |d: &[&str; 10], ten: &str, hundred: &str| {
        let mut s = String::new();
        for (v, w) in [(n / 100 % 10, hundred), (n / 10 % 10, ten)] {
            if v > 0 {
                s.push_str(if v > 1 { d[v as usize] } else { "" });
                s.push_str(w);
            }
        }
        s.push_str(d[(n % 10) as usize]);
        if n == 0 || n > 999 { n.to_string() } else { s }
    };
    let letter = |base: u8| {
        let (mut v, mut s) = (n, String::new());
        while v > 0 && s.len() < 8 {
            s.insert(0, (base + ((v - 1) % 26) as u8) as char);
            v = (v - 1) / 26;
        }
        s
    };
    match format {
        "CIRCLED_DIGIT" => after(0x2460, 20).or_else(|| (21..=35).contains(&n).then(|| char::from_u32(0x3251 + n - 21).unwrap().to_string())).unwrap_or_else(plain),
        "ROMAN_CAPITAL" | "ROMAN_SMALL" => {
            let (mut v, mut s) = (n.min(3999), String::new());
            for (k, r) in [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")] {
                while v >= k {
                    s.push_str(r);
                    v -= k;
                }
            }
            if format == "ROMAN_SMALL" { s.to_lowercase() } else { s }
        }
        "LATIN_CAPITAL" => letter(b'A'),
        "LATIN_SMALL" => letter(b'a'),
        "CIRCLED_LATIN_CAPITAL" => after(0x24B6, 26).unwrap_or_else(plain),
        "CIRCLED_LATIN_SMALL" => after(0x24D0, 26).unwrap_or_else(plain),
        "HANGUL_SYLLABLE" => pick(SYLLABLES),
        "CIRCLED_HANGUL_SYLLABLE" => after(0x326E, 14).unwrap_or_else(plain),
        "HANGUL_JAMO" => pick(JAMO),
        "CIRCLED_HANGUL_JAMO" => after(0x3260, 14).unwrap_or_else(plain),
        "HANGUL_PHONETIC" => words(&HANGUL, "십", "백"),
        "IDEOGRAPH" => words(&HANJA, "十", "百"),
        "CIRCLED_IDEOGRAPH" => after(0x3280, 10).unwrap_or_else(plain),
        "DECAGON_CIRCLE" => pick("甲乙丙丁戊己庚辛壬癸"),
        "DECAGON_CIRCLE_HANJA" => pick("子丑寅卯辰巳午未申酉戌亥"),
        _ => plain(),
    }
}

fn word_format(format: &str) -> &'static str {
    match format {
        "ROMAN_CAPITAL" => "upperRoman",
        "ROMAN_SMALL" => "lowerRoman",
        "LATIN_CAPITAL" => "upperLetter",
        "LATIN_SMALL" => "lowerLetter",
        "CIRCLED_DIGIT" => "decimalEnclosedCircle",
        "HANGUL_SYLLABLE" => "ganada",
        _ => "decimal",
    }
}

pub fn read(parts: &Parts) -> Package {
    let mut r = Reader {
        w: Word::new(),
        parts,
        letters: HashMap::new(),
        shapes: HashMap::new(),
        frames: HashMap::new(),
        lists: HashMap::new(),
        bullets: HashMap::new(),
        counts: HashMap::new(),
        outline: 0,
        sect: Section::default(),
        heads: Default::default(),
        number: None,
        hidden: [false; 3],
        master: String::new(),
        begun: false,
        first_page: true,
        width: 425.0,
        later: Vec::new(),
        note: None,
        links: 0,
        media: HashMap::new(),
        depth: 0,
        thin: false,
        low: 0.0,
    };
    r.w.tab = 40.0;
    r.w.title = parts.title.clone();
    r.w.author = parts.author.clone();
    if let Some(refs) = parts.head.root().child("refList") {
        r.shapes_of(refs);
    }
    for (i, s) in parts.sections.iter().enumerate() {
        if i > 0 {
            r.end_section();
        }
        r.start_section();
        for p in s.root().elements().filter(|e| e.name() == "p") {
            r.para(p);
        }
    }
    let last = r.closed_section();
    r.w.finish(&last)
}

impl<'a> Reader<'a> {
    fn shapes_of(&mut self, refs: El<'a>) {
        let list = |n: &str| refs.child(n).into_iter().flat_map(|l| l.elements());
        let mut faces: HashMap<(&str, u32), &str> = HashMap::new();
        for f in list("fontfaces") {
            let lang = f.attr("lang").unwrap_or("");
            for e in f.elements().filter(|e| e.name() == "font") {
                if let (Some(id), Some(n)) = (e.num("id"), e.attr("face")) {
                    faces.insert((lang, id), n);
                }
            }
        }
        for n in faces.values().collect::<std::collections::HashSet<_>>() {
            let serif = ["바탕", "명조", "Batang", "Myeongjo", "Myungjo", "궁서", "신문", "Times", "Serif"].iter().any(|k| n.contains(k));
            self.w.fonts.push((n.to_string(), if serif { "roman" } else { "swiss" }));
        }
        for b in list("borderFills") {
            let Some(id) = b.num("id") else { continue };
            let sides = ["topBorder", "rightBorder", "bottomBorder", "leftBorder"].map(|n| line(b.child(n)));
            let (fill, color) = b.child("fillBrush").map_or_else(Default::default, |f| self.brush(f));
            self.frames.insert(id, Frame { sides, color, fill });
        }
        for c in list("charProperties") {
            let Some(id) = c.num("id") else { continue };
            self.letters.insert(id, self.letters_of(c, &faces));
        }
        let mut tabs: HashMap<u32, Vec<TabStop>> = HashMap::new();
        for t in list("tabProperties") {
            let Some(id) = t.num("id") else { continue };
            let old = t.child("switch");
            let items = chosen(t);
            let half = if items.1 || old.is_none() { 0.5 } else { 1.0 };
            let v = items
                .0
                .elements()
                .filter(|e| e.name() == "tabItem")
                .map(|e| TabStop {
                    at: unit(e, "pos") * half,
                    align: match e.attr("type") {
                        Some("RIGHT") => "right",
                        Some("CENTER") => "center",
                        Some("DECIMAL") => "decimal",
                        _ => "left",
                    },
                    leader: match e.attr("leader") {
                        None | Some("NONE") => "",
                        Some("SOLID" | "LONG_DASH") => "underscore",
                        Some("DASH" | "DASH_DOT" | "DASH_DOT_DOT") => "hyphen",
                        _ => "dot",
                    },
                })
                .collect();
            tabs.insert(id, v);
        }
        for p in list("paraProperties") {
            let Some(id) = p.num("id") else { continue };
            self.shapes.insert(id, self.shape_of(p, &tabs));
        }
        let level = |h: El<'a>| Level {
            start: h.num("start").unwrap_or(1),
            format: h.attr("numFormat").unwrap_or("DIGIT"),
            text: h.text(),
            gap: if h.attr("textOffsetType") == Some("HWPUNIT") { (false, unit(h, "textOffset")) } else { (true, h.num::<f32>("textOffset").unwrap_or(50.0) / 100.0) },
            hang: h.flag("autoIndent").unwrap_or(true),
            letters: h.num("charPrIDRef").filter(|v| *v != u32::MAX),
        };
        for n in list("numberings") {
            let Some(id) = n.num("id") else { continue };
            let mut levels: Vec<(u32, Level)> = n.elements().filter(|e| e.name() == "paraHead").map(|h| (h.num("level").unwrap_or(1), level(h))).collect();
            levels.sort_by_key(|l| l.0);
            self.lists.insert(id, levels.into_iter().map(|l| l.1).collect());
        }
        for b in list("bullets") {
            let (Some(id), Some(h)) = (b.num("id"), b.child("paraHead")) else { continue };
            let c = b.attr_text("char").and_then(|c| c.chars().next()).unwrap_or('•');
            self.bullets.insert(id, (c, level(h)));
        }
    }

    fn letters_of(&self, c: El<'a>, faces: &HashMap<(&str, u32), &str>) -> Letters {
        let of = |child: &str, lang: &str| c.child(child).and_then(|e| e.num::<f32>(lang));
        let face = |lang: &str| c.child("fontRef").and_then(|e| e.num::<u32>(&lang.to_ascii_lowercase())).and_then(|id| faces.get(&(lang, id))).map_or(String::new(), |s| s.to_string());
        let size = c.num::<f32>("height").unwrap_or(1000.0) / 100.0 * of("relSz", "hangul").unwrap_or(100.0) / 100.0;
        let mut k = Chars { font: face("LATIN"), east: face("HANGUL"), size, ..Chars::default() };
        if k.font.is_empty() {
            k.font = "Batang".into();
        }
        k.color = color(c.attr("textColor")).filter(|c| *c != [0; 3]);
        k.back = color(c.attr("shadeColor")).filter(|c| *c != [255; 3]);
        if k.back.is_none() {
            k.back = c.num::<u32>("borderFillIDRef").and_then(|b| self.frames.get(&b)).and_then(|f| f.color);
        }
        k.bold = c.child("bold").is_some();
        k.italic = c.child("italic").is_some();
        k.vert = if c.child("supscript").is_some() { 1 } else if c.child("subscript").is_some() { -1 } else { 0 };
        k.stretch = of("ratio", "hangul").unwrap_or(100.0) / 100.0;
        k.spacing = size * k.stretch * of("spacing", "hangul").unwrap_or(0.0) / 100.0;
        k.rise = -size * of("offset", "hangul").unwrap_or(0.0) / 100.0;
        if let Some(u) = c.child("underline").filter(|u| !matches!(u.attr("type"), None | Some("NONE" | "TOP"))) {
            k.underline = match u.attr("shape") {
                Some("DOUBLE_SLIM" | "SLIM_THICK" | "THICK_SLIM") => "double",
                Some("DASH" | "LONG_DASH" | "DASH_DOT") => "dash",
                Some("DOT" | "CIRCLE") => "dotted",
                Some("WAVE" | "DOUBLEWAVE") => "wave",
                _ => "single",
            };
            k.underline_color = color(u.attr("color")).filter(|c| k.color.unwrap_or([0; 3]) != *c);
        }
        if let Some(u) = c.child("strikeout").and_then(|s| s.attr("shape")) {
            k.strike = !matches!(u, "NONE" | "3D");
        }
        Letters { chars: k }
    }

    fn shape_of(&self, p: El<'a>, tabs: &HashMap<u32, Vec<TabStop>>) -> Shape<'a> {
        let (set, double) = chosen(p);
        let half = if double { 0.5 } else { 1.0 };
        let m = set.child("margin");
        let dist = |n: &str| {
            m.and_then(|m| m.child(n)).map_or(0.0, |e| {
                let v = unit(e, "value") * half;
                // A width of characters.
                if e.attr("unit") == Some("CHAR") { v * 100.0 * 5.0 } else { v }
            })
        };
        let mut q = Para { left: dist("left"), right: dist("right"), first: dist("intent"), before: dist("prev"), after: dist("next"), widow: false, ..Para::default() };
        // A negative first line hangs: the others move in.
        if q.first < 0.0 {
            q.left -= q.first;
        }
        let ls = set.child("lineSpacing");
        let v = ls.map_or(160.0, |l| l.num("value").unwrap_or(160.0));
        let pitch = match ls.and_then(|l| l.attr("type")) {
            Some("FIXED") => Pitch::Fixed(v / 100.0 * half),
            Some("BETWEEN_LINES" | "BETWEENLINES") => Pitch::Between(v / 100.0 * half),
            Some("AT_LEAST" | "ATLEAST") => Pitch::Least(v / 100.0 * half),
            _ => Pitch::Share(v / 100.0),
        };
        q.align = match p.child("align").and_then(|a| a.attr("horizontal")) {
            Some("LEFT") => "left",
            Some("RIGHT") => "right",
            Some("CENTER") => "center",
            Some("DISTRIBUTE" | "DISTRIBUTE_SPACE") => "distribute",
            _ => "both",
        };
        if let Some(b) = p.child("breakSetting") {
            let on = |n: &str| b.flag(n).unwrap_or(false);
            (q.widow, q.keep_next, q.keep_lines, q.page_break_before) = (on("widowOrphan"), on("keepWithNext"), on("keepLines"), on("pageBreakBefore"));
            q.break_words = b.attr("breakNonLatinWord") != Some("KEEP_WORD");
        }
        if let Some((b, f)) = p.child("border").and_then(|b| Some((b, self.frames.get(&b.num("borderFillIDRef")?)?))) {
            for (i, (side, n)) in f.sides.iter().zip(["offsetTop", "offsetRight", "offsetBottom", "offsetLeft"]).enumerate() {
                q.borders[i] = side.map(|l| Line { space: unit(b, n).max(0.0), ..l });
            }
            q.shade = f.color;
        }
        q.tabs = p.num("tabPrIDRef").and_then(|t| tabs.get(&t)).cloned().unwrap_or_default();
        let h = p.child("heading");
        let head = (h.and_then(|h| h.attr("type")).unwrap_or("NONE"), h.and_then(|h| h.num("idRef")).unwrap_or(0), h.and_then(|h| h.num("level")).unwrap_or(0));
        if head.0 == "OUTLINE" {
            q.outline = (head.2 as u8 + 1).min(9);
        }
        Shape { para: q, pitch, head }
    }

    /// A fill as DrawingML, and its colour when it is one.
    fn brush(&mut self, f: El<'a>) -> (String, Option<[u8; 3]>) {
        let alpha = |e: El| {
            let a = e.num::<f32>("alpha").unwrap_or(0.0);
            let a = if a > 1.0 { a / 255.0 } else { a };
            if a > 0.0 { format!("<alpha val=\"{}\"/>", ((1.0 - a) * 100_000.0) as i32) } else { String::new() }
        };
        if let Some(b) = f.child("winBrush") {
            let Some(c) = color(b.attr("faceColor")) else { return Default::default() };
            if let (Some(style), Some(h)) = (b.attr("hatchStyle"), color(b.attr("hatchColor"))) {
                let name = match style {
                    "HORIZONTAL" => "horz",
                    "VERTICAL" => "vert",
                    "BACK_SLASH" => "dnDiag",
                    "SLASH" => "upDiag",
                    "CROSS" => "cross",
                    _ => "diagCross",
                };
                return (format!("<pattFill prst=\"{name}\"><fgClr><srgbClr val=\"{}\"/></fgClr><bgClr><srgbClr val=\"{}\"/></bgClr></pattFill>", hex(h), hex(c)), Some(c));
            }
            return (format!("<solidFill><srgbClr val=\"{}\">{}</srgbClr></solidFill>", hex(c), alpha(b)), Some(c));
        }
        if let Some(g) = f.child("gradation") {
            let colors: Vec<[u8; 3]> = g.elements().filter_map(|c| color(c.attr("value"))).collect();
            if colors.is_empty() {
                return Default::default();
            }
            // In lines they go from the middle to both sides when asked to.
            let mut colors = colors;
            if g.attr("type") == Some("LINEAR") && colors.len() == 2 && g.num::<f32>("centerY").is_some_and(|y| y > 0.0 && y < 100.0) {
                colors.insert(0, colors[1]);
            }
            let last = colors.len().max(2) - 1;
            let stops: String = colors.iter().enumerate().map(|(i, c)| format!("<gs pos=\"{}\"><srgbClr val=\"{}\">{}</srgbClr></gs>", i * 100_000 / last, hex(*c), alpha(g))).collect();
            let mix = colors[colors.len() / 2];
            let (x, y) = (g.num::<f32>("centerX").unwrap_or(50.0), g.num::<f32>("centerY").unwrap_or(50.0));
            let way = match g.attr("type") {
                Some("LINEAR") => format!("<lin ang=\"{}\"/>", ((90.0 - g.num::<f32>("angle").unwrap_or(0.0)).rem_euclid(360.0) * 60_000.0) as i32),
                kind => {
                    let name = if kind == Some("SQUARE") { "rect" } else { "circle" };
                    let k = |v: f32| (v * 1000.0) as i32;
                    format!("<path path=\"{name}\"><fillToRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/></path>", k(x), k(y), k(100.0 - x), k(100.0 - y))
                }
            };
            return (format!("<gradFill><gsLst>{stops}</gsLst>{way}</gradFill>"), Some(mix));
        }
        if let Some(i) = f.child("imgBrush") {
            if let Some(id) = i.child("img").and_then(|i| i.attr("binaryItemIDRef")).and_then(|n| self.picture(n)) {
                let how = if i.attr("mode").is_some_and(|m| m.starts_with("TILE")) { "<tile/>" } else { "<stretch/>" };
                return (format!("<blipFill><blip r:embed=\"r{id}\"/>{how}</blipFill>"), None);
            }
        }
        Default::default()
    }

    /// The id of a picture within the document.
    fn picture(&mut self, name: &str) -> Option<u32> {
        if let Some(id) = self.media.get(name) {
            return Some(*id);
        }
        let d = (self.parts.file)(name)?;
        // Objects keep a picture of themselves.
        let d = if is_cfb(&d) || d.get(4..).is_some_and(is_cfb) { super::five::picture_of(&d)? } else { d };
        let id = self.w.media(d);
        self.media.insert(name.to_string(), id);
        Some(id)
    }

    // --- sections -----------------------------------------------------------

    fn start_section(&mut self) {
        (self.begun, self.first_page) = (false, true);
        self.hidden = [false; 3];
        self.sect = Section { headers: [None; 3], footers: [None; 3], first_number: None, title: false, start: "nextPage", ..self.sect.clone() };
    }

    fn end_section(&mut self) {
        let s = self.closed_section();
        self.w.section(&s);
    }

    /// The section with its headers and footers.
    fn closed_section(&mut self) -> Section {
        let mut s = self.sect.clone();
        let master = std::mem::take(&mut self.master);
        let first = self.hidden;
        let place = self.number;
        for bottom in [false, true] {
            let mut set = [None, None, None];
            for (k, slot) in [(0, 2), (1, 1), (0, 0)] {
                if slot == 0 && !first.iter().any(|h| *h) {
                    continue;
                }
                let hide = |i: usize| slot == 0 && first[i];
                let mut t = if hide(bottom as usize) { String::new() } else { self.heads[bottom as usize][k].clone() };
                if let Some((pos, format, side)) = place.filter(|p| p.0.starts_with("TOP") != bottom && !hide(2)) {
                    let align = match pos.rsplit('_').next() {
                        Some("LEFT") => "left",
                        Some("RIGHT") => "right",
                        Some("OUTSIDE") => ["right", "left"][k],
                        Some("INSIDE") => ["left", "right"][k],
                        _ => "center",
                    };
                    s.number_format = word_format(format);
                    let c = self.letters.get(&0).map(|l| l.chars.clone()).unwrap_or_default();
                    self.w.open();
                    let dash = if side.is_empty() { String::new() } else { format!("{side} ") };
                    self.w.text(&c, &dash);
                    self.w.field(&c, "PAGE", "1");
                    self.w.text(&c, &dash.chars().rev().collect::<String>());
                    self.w.para(&Para { align, ..Para::default() }, &c);
                    t.push_str(&self.w.close());
                }
                if !bottom {
                    t.push_str(&master);
                }
                if !t.is_empty() {
                    set[slot] = Some(self.w.header(&t, bottom));
                }
            }
            if bottom { s.footers = set } else { s.headers = set }
        }
        s.title = first.iter().any(|h| *h);
        self.w.even_odd |= self.heads.iter().any(|h| h[0] != h[1]) || place.is_some_and(|p| p.0.ends_with("SIDE"));
        s
    }

    fn section_props(&mut self, e: El<'a>) {
        self.outline = e.num("outlineShapeIDRef").unwrap_or(0);
        if let Some(t) = e.num::<f32>("tabStopVal").or(e.num("tabStop")).filter(|t| *t > 100.0) {
            self.w.tab = t / 100.0;
        }
        if let Some(p) = e.child("pagePr") {
            let (mut w, mut h) = (unit(p, "width"), unit(p, "height"));
            if p.attr("landscape") == Some("NARROWLY") {
                (w, h) = (h, w);
            }
            let s = &mut self.sect;
            if w > 20.0 && h > 20.0 {
                (s.width, s.height) = (w, h);
            }
            if let Some(m) = p.child("margin") {
                let v = |n: &str| unit(m, n).max(0.0);
                s.margin = [v("top") + v("header"), v("right"), v("bottom") + v("footer"), v("left") + v("gutter")];
                (s.header, s.footer) = (v("top"), v("bottom"));
            }
            self.width = (s.width - s.margin[1] - s.margin[3]).max(20.0);
        }
        if let Some(n) = e.child("startNum").and_then(|s| s.num::<i32>("page")).filter(|n| *n > 0) {
            self.sect.first_number = Some(n);
        }
        if let Some(v) = e.child("visibility") {
            let on = |n: &str| v.flag(n).unwrap_or(false);
            self.hidden = [on("hideFirstHeader"), on("hideFirstFooter"), on("hideFirstPageNum")];
        }
        let border = e.elements().find(|b| b.name() == "pageBorderFill" && b.attr("type") == Some("BOTH"));
        if let Some((b, f)) = border.and_then(|b| Some((b, self.frames.get(&b.num("borderFillIDRef")?)?))) {
            let o = b.child("offset");
            let f = f.clone();
            let m = self.sect.margin;
            // Around the area of the text, unless it says otherwise.
            let body = matches!(b.attr("textBorder"), None | Some("PAPER"));
            let room = ["top", "right", "bottom", "left"].map(|n| o.map_or(14.0, |o| unit(o, n)));
            for i in 0..4 {
                let space = if body { (m[i] - room[i]).max(0.0) } else { room[i] };
                self.sect.borders[i] = f.sides[i].map(|l| Line { space, ..l });
            }
            if !f.fill.is_empty() {
                let (w, h) = (self.sect.width, self.sect.height);
                let r = if b.attr("fillArea") == Some("PAPER") { [0.0, 0.0, w, h] } else { [m[3], m[0], w - m[1], h - m[2]] };
                let (w, h) = (r[2] - r[0], r[3] - r[1]);
                let d = format!("<wsp><spPr><xfrm><off x=\"0\" y=\"0\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/>{}<ln><noFill/></ln></spPr></wsp>", emu(w), emu(h), f.fill);
                self.w.open();
                self.w.float(w, h, &Float { across: ("page", Spot::At(r[0])), down: ("page", Spot::At(r[1])), wrap: "None", behind: true, ..Float::default() }, &d);
                self.w.para(&Para { line: LineHeight::Exactly(1.0), ..Para::default() }, &Chars { size: 1.0, ..Chars::default() });
                let t = self.w.close();
                self.master.push_str(&t);
            }
        }
        // Objects behind the text of every page.
        let masters: Vec<&str> = e.elements().filter(|m| m.name() == "masterPage").filter_map(|m| m.attr("idRef")).collect();
        for m in masters {
            let Some(list) = self.parts.masters.get(m).filter(|d| d.root().attr("type") != Some("OPTIONAL_PAGE")).and_then(|d| d.root().find("subList")) else { continue };
            // Everything gets a place of its own: lines there would push the
            // text of the pages down.
            (self.thin, self.low) = (true, 0.0);
            let t = self.story(list);
            self.thin = false;
            self.master.push_str(&t);
        }
    }

    /// Paragraphs of their own.
    fn story(&mut self, list: El<'a>) -> String {
        self.depth += 1;
        self.w.open();
        let later = std::mem::take(&mut self.later);
        if self.depth < 24 {
            for p in list.elements().filter(|e| e.name() == "p") {
                self.para(p);
            }
        }
        self.later = later;
        self.depth -= 1;
        self.w.close()
    }

    /// The story of a part with a width of its own.
    fn boxed(&mut self, list: El<'a>, width: f32) -> String {
        let old = std::mem::replace(&mut self.width, width.max(5.0));
        let t = self.story(list);
        self.width = old;
        t
    }

    // --- paragraphs ---------------------------------------------------------

    fn para(&mut self, p: El<'a>) {
        // One that only says what the pages are like.
        if p.attr("hidden").is_some() {
            if let Some(s) = p.find("secPr") {
                self.section_props(s);
            }
            return;
        }
        let shape = p.num("paraPrIDRef").and_then(|i| self.shapes.get(&i)).cloned();
        let shape = shape.unwrap_or(Shape { para: Para { widow: false, align: "both", ..Para::default() }, pitch: Pitch::Share(1.6), head: ("NONE", 0, 0) });
        let mut state = State { para: shape.para.clone(), size: 0.0, object: false, text: false, only: true, chars: Chars::default(), pitch: shape.pitch, gap: 0.0 };
        if self.depth == 0 {
            if p.flag("pageBreak") == Some(true) && self.begun {
                state.para.page_break_before = true;
                self.first_page = false;
            }
            if p.flag("columnBreak") == Some(true) && self.begun {
                self.w.break_to("column");
            }
        }
        let runs: Vec<El<'a>> = p.elements().filter(|e| e.name() == "run").collect();
        state.chars = runs.first().and_then(|r| r.num("charPrIDRef")).and_then(|c| self.letters.get(&c)).map(|l| l.chars.clone()).unwrap_or_default();
        let empty = !runs.iter().any(|r| r.elements().any(|e| !matches!(e.name(), "secPr" | "ctrl") && (e.name() != "t" || e.nodes().next().is_some())));
        let mut headed = false;
        for r in &runs {
            let chars = r.num("charPrIDRef").and_then(|c| self.letters.get(&c)).map(|l| l.chars.clone()).unwrap_or_default();
            for e in r.content() {
                if !headed && !matches!(e.name(), "secPr" | "ctrl") && !empty {
                    headed = true;
                    self.heading(&shape, &mut state);
                }
                self.part(e, &chars, &mut state);
            }
            state.chars = chars;
        }
        while self.links > 0 {
            self.w.end_link();
            self.links -= 1;
        }
        self.finish_para(&shape, state);
    }

    fn finish_para(&mut self, shape: &Shape, state: State) {
        // The place of an object alone takes no line.
        if !state.only && !state.text && state.gap > 0.0 {
            self.w.para(&Para { line: LineHeight::Exactly(state.gap), ..Para::default() }, &Chars { size: 1.0, ..Chars::default() });
        } else if state.only || self.w.in_para() {
            let size = if state.size > 0.0 { state.size } else { state.chars.size };
            let mut q = state.para;
            q.line = match shape.pitch {
                Pitch::Share(v) if state.object => LineHeight::AtLeast(size * v),
                Pitch::Share(v) => LineHeight::Exactly(size * v),
                Pitch::Fixed(v) => LineHeight::Exactly(v),
                Pitch::Between(v) => LineHeight::AtLeast(size * 1.2 + v),
                Pitch::Least(v) => LineHeight::AtLeast(v.max(size * 1.2)),
            };
            if self.thin && self.depth == 1 {
                let high = match q.line {
                    LineHeight::Exactly(v) | LineHeight::AtLeast(v) => v,
                    _ => size * 1.6,
                };
                if state.text {
                    let runs = self.w.take_runs();
                    self.w.open();
                    self.w.raw(&runs);
                    self.w.para(&q, &state.chars);
                    let t = self.w.close();
                    let m = self.sect.margin;
                    let b = Word::text_box(self.width, high, None, None, [0.0; 4], true, &t);
                    self.w.float(self.width, high, &Float { across: ("page", Spot::At(m[3])), down: ("page", Spot::At(m[0] + self.low)), wrap: "None", behind: true, ..Float::default() }, &b);
                }
                self.low += high;
                self.w.para(&Para { line: LineHeight::Exactly(0.05), ..Para::default() }, &Chars { size: 1.0, ..Chars::default() });
            } else {
                self.w.para(&q, &state.chars);
            }
        }
        self.begun = true;
        for t in std::mem::take(&mut self.later) {
            self.w.paragraphs(&t);
        }
    }

    /// The number or the bullet of a paragraph.
    fn heading(&mut self, shape: &Shape, state: &mut State) {
        let (kind, id, level) = shape.head;
        let level = level.min(9);
        let (text, l) = match kind {
            "BULLET" => match self.bullets.get(&id) {
                Some((c, l)) => (c.to_string(), l),
                None => return,
            },
            "NUMBER" | "OUTLINE" => {
                let id = if kind == "OUTLINE" { self.outline } else { id };
                let Some(list) = self.lists.get(&id).filter(|l| l.len() > level) else { return };
                let n = self.counts.entry(id).or_insert([u32::MAX; 10]);
                n[level] = if n[level] == u32::MAX { list[level].start.max(1) } else { n[level].saturating_add(1) };
                n[level + 1..].fill(u32::MAX);
                for (k, v) in n[..level].iter_mut().enumerate() {
                    if *v == u32::MAX {
                        *v = list[k].start.max(1);
                    }
                }
                let of = |k: usize| list.get(k).filter(|_| n[k] != u32::MAX).map(|l| number(n[k], l.format)).unwrap_or_default();
                let mut s = String::new();
                let mut c = list[level].text.chars().peekable();
                while let Some(x) = c.next() {
                    match (x, c.peek().copied()) {
                        ('^', Some(d @ '1'..='9')) => {
                            c.next();
                            s.push_str(&of(d as usize - '1' as usize));
                        }
                        ('^', Some('0')) => {
                            c.next();
                            s.push_str(&of(9));
                        }
                        // The numbers of all levels up to this.
                        ('^', Some(d @ ('n' | 'N'))) => {
                            c.next();
                            s.push_str(&(0..=level).map(of).collect::<Vec<_>>().join("."));
                            if d == 'N' {
                                s.push('.');
                            }
                        }
                        _ => s.push(x),
                    }
                }
                (s, &list[level])
            }
            _ => return,
        };
        if text.is_empty() {
            return;
        }
        let mut chars = state.chars.clone();
        // Bullets of fonts that number their signs themselves.
        if text.chars().all(|c| ('\u{F020}'..='\u{F0FF}').contains(&c)) {
            (chars.font, chars.east) = ("Wingdings".into(), String::new());
        }
        if let Some(c) = l.letters.and_then(|i| self.letters.get(&i)) {
            chars = Chars { size: chars.size, ..c.chars.clone() };
        }
        chars.underline = "";
        let size = chars.size;
        let width: f32 = text.chars().map(|c| if (c as u32) < 0x1100 { if c.is_ascii_punctuation() { 0.35 } else { 0.55 } } else { 1.0 }).sum::<f32>() * size;
        let gap = if l.gap.0 { size * l.gap.1 } else { l.gap.1 };
        if l.hang {
            // The text stands behind it in all lines.
            let start = state.para.left + state.para.first;
            state.para.left = start + width + gap;
            state.para.first = -(width + gap);
            self.w.text(&chars, &text);
            self.w.text(&chars, "\t");
        } else {
            self.w.text(&chars, &(text + " "));
        }
        state.text = true;
    }

    /// A part of a run.
    fn part(&mut self, e: El<'a>, chars: &Chars, state: &mut State) {
        match e.name() {
            "t" => self.text(e, chars, state),
            "secPr" if self.depth == 0 => self.section_props(e),
            "ctrl" => {
                for c in e.elements() {
                    self.control(c, chars, state);
                }
            }
            "equation" => {
                let Some(s) = e.child("script") else { return };
                let size = e.num::<f32>("baseUnit").unwrap_or(1000.0) / 100.0;
                state.object = true;
                state.text = true;
                state.size = state.size.max(size);
                let inline = e.child("pos").and_then(|p| p.flag("treatAsChar")) != Some(false);
                if !inline && !self.w.in_para() {
                    state.para.align = "left";
                }
                self.w.raw(&equation::read(&s.text(), Language::Hangul));
            }
            "compose" => {
                let t = e.attr_text("composeText").unwrap_or_default().to_string();
                let t = match (e.attr("circleType"), t.parse::<u32>()) {
                    (Some(c), Ok(n)) if c.contains("CIRCLE") && (1..=35).contains(&n) => number(n, "CIRCLED_DIGIT"),
                    _ => t,
                };
                self.put(&t, chars, state);
            }
            "dutmal" => {
                let t = |n: &str| e.child(n).map(|t| t.text()).unwrap_or_default();
                self.put(&t("mainText"), chars, state);
                let small = Chars { size: chars.size * 0.6, rise: chars.size * 0.5, ..chars.clone() };
                self.w.text(&small, &t("subText"));
            }
            "tbl" => self.table(e, state),
            n if OBJECTS.contains(&n) => self.object(e, chars, state),
            _ => {}
        }
    }

    fn put(&mut self, t: &str, chars: &Chars, state: &mut State) {
        // Spaces after a table would be beside it.
        if !state.only && !state.text && state.gap > 0.0 && t.trim().is_empty() {
            return;
        }
        if !t.is_empty() {
            self.w.text(chars, t);
            state.text = true;
            state.size = state.size.max(chars.size);
        }
    }

    fn text(&mut self, e: El<'a>, chars: &Chars, state: &mut State) {
        let mut marked: Option<Chars> = None;
        let mut deleted = false;
        for n in e.nodes() {
            let c = marked.as_ref().unwrap_or(chars).clone();
            match n {
                Child::Text(t) if !deleted => self.put(&t, &c, state),
                Child::Element(x) => match x.name() {
                    "tab" => self.put("\t", &c, state),
                    "lineBreak" => self.put("\n", &c, state),
                    "nbSpace" | "fwSpace" => self.put(if x.name() == "nbSpace" { "\u{A0}" } else { "\u{2002}" }, &c, state),
                    "hyphen" => self.put("\u{1E}", &c, state),
                    "markpenBegin" => marked = Some(Chars { back: color(x.attr("color")), ..chars.clone() }),
                    "markpenEnd" => marked = None,
                    "deleteBegin" => deleted = true,
                    "deleteEnd" => deleted = false,
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn control(&mut self, e: El<'a>, chars: &Chars, state: &mut State) {
        match e.name() {
            "colPr" if self.depth == 0 => {
                let n = e.num::<usize>("colCount").unwrap_or(1).clamp(1, 60);
                let mut columns = Vec::new();
                if n > 1 {
                    let sizes: Vec<(f32, f32)> = e.elements().filter(|c| c.name() == "colSz").map(|c| (unit(c, "width"), unit(c, "gap"))).collect();
                    if e.flag("sameSz") == Some(false) && sizes.len() == n {
                        // They are shares of the width.
                        let total: f32 = sizes.iter().map(|s| s.0 + s.1).sum();
                        columns = sizes.iter().map(|s| (s.0 / total * self.width, s.1 / total * self.width)).collect();
                    } else {
                        let gap = unit(e, "sameGap");
                        columns = vec![((self.width - gap * (n - 1) as f32) / n as f32, gap); n];
                    }
                }
                if columns == self.sect.columns {
                    return;
                }
                if self.begun {
                    self.end_section();
                    self.start_section();
                    self.sect.start = "continuous";
                }
                self.sect.columns = columns;
                self.sect.col_line = e.child("colLine").is_some_and(|l| l.attr("type") != Some("NONE"));
            }
            n @ ("header" | "footer") => {
                let Some(list) = e.child("subList") else { return };
                let t = self.boxed(list, self.width);
                let set = &mut self.heads[(n == "footer") as usize];
                match e.attr("applyPageType") {
                    Some("EVEN") => set[1] = t,
                    Some("ODD") => set[0] = t,
                    _ => *set = [t.clone(), t],
                }
            }
            n @ ("footNote" | "endNote") if self.note.is_none() => {
                let Some(list) = e.child("subList") else { return };
                let end = n == "endNote";
                self.note = Some(end);
                let t = self.boxed(list, self.width);
                self.note = None;
                self.w.note(chars, &t, end);
                state.text = true;
                state.size = state.size.max(chars.size);
                if let Some(c) = suffix(e.num("suffixChar")) {
                    self.w.text(&Chars { vert: 1, ..chars.clone() }, &c.to_string());
                }
            }
            "autoNum" => {
                let format = e.child("autoNumFormat");
                match e.attr("numType") {
                    Some("PAGE") => self.w.field(chars, "PAGE", "1"),
                    Some("TOTAL_PAGE") => self.w.field(chars, "NUMPAGES", "1"),
                    Some("FOOTNOTE" | "ENDNOTE") => {
                        if let Some(end) = self.note {
                            self.w.note_mark(chars, end);
                            let after = format.and_then(|f| f.attr_text("suffixChar")).unwrap_or_default().to_string();
                            self.w.text(chars, &(after + " "));
                        }
                    }
                    _ => {
                        let n = e.num("num").unwrap_or(1);
                        self.w.text(chars, &number(n, format.and_then(|f| f.attr("type")).unwrap_or("DIGIT")));
                    }
                }
                state.text = true;
                state.size = state.size.max(chars.size);
            }
            "newNum" if self.depth == 0 && e.attr("numType") == Some("PAGE") && self.first_page => self.sect.first_number = e.num("num"),
            "pageNum" => self.number = e.attr("pos").filter(|p| *p != "NONE").map(|p| (p, e.attr("formatType").unwrap_or("DIGIT"), e.attr("sideChar").unwrap_or(""))),
            "pageHiding" if self.first_page && self.depth == 0 => {
                let on = |n: &str| e.flag(n).unwrap_or(false);
                self.hidden = [self.hidden[0] || on("hideHeader"), self.hidden[1] || on("hideFooter"), self.hidden[2] || on("hidePageNum")];
            }
            "bookmark" => {
                if let Some(n) = e.attr_text("name") {
                    self.w.bookmark(&n);
                }
            }
            "fieldBegin" if e.attr("type") == Some("HYPERLINK") && self.links == 0 => {
                let of = |n: &str| e.child("parameters").and_then(|p| p.elements().find(|s| s.attr("name") == Some(n))).map(|s| s.text());
                let to = of("Path").or_else(|| of("Command").map(|c| c.replace("\\:", ":").replace("\\?", "?").split(';').next().unwrap_or("").to_string())).unwrap_or_default();
                if to.contains("://") || to.starts_with("mailto:") || to.starts_with("www.") {
                    self.w.link(to.trim());
                    self.links += 1;
                }
            }
            "fieldEnd" if self.links > 0 => {
                self.w.end_link();
                self.links -= 1;
            }
            _ => {}
        }
    }

    // --- tables -------------------------------------------------------------

    fn table(&mut self, e: El<'a>, state: &mut State) {
        let rows: Vec<El<'a>> = e.elements().filter(|r| r.name() == "tr").collect();
        let place = Place::of(e, self.width);
        let inner = e.child("inMargin");
        struct At<'a> {
            e: El<'a>,
            row: usize,
            col: usize,
            rows: usize,
            cols: usize,
            size: (f32, f32),
        }
        let mut cells: Vec<At> = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            for c in r.elements().filter(|c| c.name() == "tc") {
                let n = |child: &str, a: &str| c.child(child).and_then(|x| x.num::<usize>(a));
                let size = c.child("cellSz").map_or((20.0, 10.0), |s| (unit(s, "width").max(0.5), unit(s, "height").max(0.0)));
                cells.push(At { e: c, row: n("cellAddr", "rowAddr").unwrap_or(i).min(20_000), col: n("cellAddr", "colAddr").unwrap_or(0).min(1000), rows: n("cellSpan", "rowSpan").unwrap_or(1).clamp(1, 20_000), cols: n("cellSpan", "colSpan").unwrap_or(1).clamp(1, 1000), size });
            }
        }
        if cells.is_empty() {
            return;
        }
        // Rows and columns count only where some cell starts.
        let starts = |v: Vec<usize>| {
            let mut v = v;
            v.sort_unstable();
            v.dedup();
            v
        };
        let (rows_at, cols_at) = (starts(cells.iter().map(|c| c.row).collect()), starts(cells.iter().map(|c| c.col).collect()));
        for c in &mut cells {
            let (r, k) = (rows_at.partition_point(|v| *v < c.row), cols_at.partition_point(|v| *v < c.col));
            c.rows = rows_at.partition_point(|v| *v < c.row + c.rows).max(r + 1) - r;
            c.cols = cols_at.partition_point(|v| *v < c.col + c.cols).max(k + 1) - k;
            (c.row, c.col) = (r, k);
        }
        let (nrows, ncols) = (rows_at.len(), cols_at.len());
        if nrows * ncols > 4_000_000 {
            return;
        }
        // Widths of the columns and heights of the rows, from cells over one,
        // then over more of them.
        let solve = |n: usize, spans: Vec<(usize, usize, f32)>| {
            let mut v = vec![0f32; n];
            let mut spans = spans;
            spans.sort_by_key(|s| s.1);
            for (at, count, size) in spans {
                let part = &mut v[at.min(n)..(at + count).min(n)];
                let (known, open) = (part.iter().sum::<f32>(), part.iter().filter(|v| **v == 0.0).count());
                if open > 0 {
                    let each = ((size - known) / open as f32).max(0.5);
                    part.iter_mut().filter(|v| **v == 0.0).for_each(|v| *v = each);
                }
            }
            v
        };
        let widths = solve(ncols, cells.iter().map(|c| (c.col, c.cols, c.size.0)).collect());
        let heights = solve(nrows, cells.iter().map(|c| (c.row, c.rows, c.size.1)).collect());
        let base = e.num::<u32>("borderFillIDRef").and_then(|b| self.frames.get(&b)).cloned().unwrap_or_default();
        let pad = |m: Option<El>| m.map(|m| ["top", "right", "bottom", "left"].map(|n| unit(m, n).clamp(0.0, 100.0)));
        let usual = pad(inner).unwrap_or([1.41, 5.1, 1.41, 5.1]);
        let mut grid: Vec<Vec<Option<(usize, bool)>>> = vec![vec![None; ncols]; nrows];
        for (i, c) in cells.iter().enumerate() {
            for y in c.row..(c.row + c.rows).min(nrows) {
                for x in c.col..(c.col + c.cols).min(ncols) {
                    grid[y][x].get_or_insert((i, y == c.row));
                }
            }
        }
        let mut t = Table { grid: widths.clone(), pad: usual, ..Table::default() };
        let mut contents: HashMap<usize, (String, Cell)> = HashMap::new();
        for (i, c) in cells.iter().enumerate() {
            let own = if c.e.flag("hasMargin") == Some(true) { pad(c.e.child("cellMargin")) } else { None };
            let p = own.unwrap_or(usual);
            let width: f32 = widths[c.col..(c.col + c.cols).min(ncols)].iter().sum();
            let list = c.e.child("subList");
            let turned = list.is_some_and(|l| l.attr("textDirection").is_some_and(|d| d != "HORIZONTAL"));
            let text = list.map(|l| self.boxed(l, if turned { c.size.1 } else { width } - p[1] - p[3])).unwrap_or_default();
            let f = c.e.num::<u32>("borderFillIDRef").and_then(|b| self.frames.get(&b)).cloned().unwrap_or_default();
            let valign = match list.and_then(|l| l.attr("vertAlign")) {
                Some("CENTER") => "center",
                Some("BOTTOM") => "bottom",
                _ => "",
            };
            contents.insert(i, (text, Cell { width, span: c.cols, borders: f.sides, shade: f.color.or(base.color), fill: if f.fill.starts_with("<gradFill") || f.fill.starts_with("<blipFill") { f.fill.clone() } else { String::new() }, pad: own, valign, turn: if turned { "tbRl" } else { "" }, ..Cell::default() }));
        }
        for (y, r) in grid.iter().enumerate() {
            let mut row = Row { height: Some((heights[y], false)), ..Row::default() };
            let mut x = 0;
            while x < ncols {
                let Some((i, top)) = r[x] else {
                    row.cells.push(Cell { width: widths[x], span: 1, ..Cell::default() });
                    x += 1;
                    continue;
                };
                let c = &cells[i];
                let (text, made) = &contents[&i];
                let span = (c.col + c.cols).min(ncols) - x;
                let mut cell = Cell { span, ..made.clone() };
                if c.rows > 1 {
                    cell.merge = Some(top);
                }
                if top {
                    cell.content = text.clone();
                    row.header |= c.e.flag("header") == Some(true) && e.flag("repeatHeader") != Some(false);
                }
                row.cells.push(cell);
                x += span;
            }
            row.header &= t.rows.iter().all(|r| r.header);
            row.cant_split = e.attr("pageBreak") != Some("CELL");
            t.rows.push(row);
        }
        let caption = e.child("caption").and_then(|c| Some((c.attr("side") == Some("TOP"), c.child("subList")?)));
        let total: f32 = widths.iter().sum();
        // Where it stands: in the line, or at a place from the margin.
        if place.inline {
            t.align = match state.para.align {
                "center" => "center",
                "right" => "right",
                _ => "",
            };
            t.indent = state.para.left.max(0.0) + state.para.first.min(0.0);
        } else {
            match place.across.1 {
                Spot::At(x) => t.indent = if place.across.0 == "page" { x - self.sect.margin[3] } else { x },
                Spot::Align(a) => t.align = if a == "left" { "" } else { a },
            }
            let aside = total < self.width * 0.95 && matches!(place.wrap, "Square");
            if aside || place.down.0 != "paragraph" {
                let mut f = super::super::word::Frame { across: if place.across.0 == "column" { "text" } else { place.across.0 }, down: if place.down.0 == "paragraph" { "text" } else { place.down.0 }, w: total, ..Default::default() };
                match place.across.1 {
                    Spot::At(x) => f.x = x,
                    Spot::Align(a) => f.align = a,
                }
                match place.down.1 {
                    Spot::At(y) => f.y = y,
                    Spot::Align(a) => f.valign = a,
                }
                t.place = Some(f);
            }
        }
        if place.wrap == "None" && !place.inline {
            // Nothing makes room for it.
            self.w.open();
            t.indent = 0.0;
            (t.align, t.place) = ("", None);
            self.w.table(&t);
            let text = self.w.close();
            let h = heights.iter().sum::<f32>().max(1.0);
            let b = Word::text_box(total, h, None, None, [0.0; 4], false, &text);
            self.w.float(total, h, &Float { across: place.across, down: place.down, wrap: "None", dist: [0.0; 4], behind: place.behind, z: place.z }, &b);
            return;
        }
        // What is before it in the line becomes a paragraph of its own.
        if self.w.in_para() && place.inline {
            let q = Para { after: 0.0, ..state.para.clone() };
            self.w.para(&q, &state.chars);
            (state.para.page_break_before, state.para.before) = (false, 0.0);
        } else if state.para.page_break_before && !self.w.in_para() {
            let tiny = Chars { size: 1.0, ..Chars::default() };
            self.w.para(&Para { page_break_before: true, line: LineHeight::Exactly(1.0), ..Para::default() }, &tiny);
            state.para.page_break_before = false;
        }
        let runs = self.w.take_runs();
        let caption = caption.map(|c| (c.0, self.boxed(c.1, self.width))).unwrap_or_default();
        self.w.open();
        if caption.0 {
            self.w.paragraphs(&caption.1);
        }
        self.w.table(&t);
        if !caption.0 {
            self.w.paragraphs(&caption.1);
        }
        let made = self.w.close();
        self.w.raw(&runs);
        // It may be further down than the first line of its paragraph.
        if !place.inline && place.down.0 == "paragraph" && t.place.is_none() && matches!(place.down.1, Spot::At(y) if y > state.chars.size * 0.7) {
            self.later.push(made);
            return;
        }
        self.w.paragraphs(&made);
        if place.inline {
            // Below it is what the line has to the next.
            let gap = place.dist[2] + if let Pitch::Share(v) = state.pitch { (state.chars.size * (v - 1.0)).max(0.0) } else { 0.0 };
            state.gap = gap;
            (state.text, state.only, state.size) = (false, false, 0.0);
        } else if !state.text {
            state.only = false;
        }
        self.begun = true;
    }

    // --- objects ------------------------------------------------------------

    fn object(&mut self, e: El<'a>, chars: &Chars, state: &mut State) {
        let p = Place::of(e, self.width);
        let (w, h) = p.size;
        if self.depth > 20 {
            return;
        }
        let Some(drawing) = self.drawing(e, (w, h), chars) else { return };
        let caption = e.child("caption").and_then(|c| c.child("subList"));
        if p.inline {
            self.w.inline(w, h, &drawing);
            state.object = true;
            state.text = true;
            state.size = state.size.max(chars.size);
        } else {
            // Nothing but the place of it is in the paragraph.
            self.w.float(w, h, &Float { across: p.across, down: p.down, wrap: p.wrap, dist: p.dist, behind: p.behind, z: p.z }, &drawing);
        }
        let Some(list) = caption else { return };
        let c = e.child("caption").unwrap();
        match p.down.1 {
            Spot::At(y) if !p.inline && matches!(c.attr("side"), Some("TOP" | "BOTTOM")) => {
                let t = self.boxed(list, w);
                let gap = unit(c, "gap");
                let high = state.chars.size * 1.6;
                let y = if c.attr("side") == Some("TOP") { y - gap - high } else { y + h + gap };
                let b = Word::text_box(w, high, None, None, [0.0; 4], true, &t);
                self.w.float(w, high, &Float { across: p.across, down: (p.down.0, Spot::At(y)), wrap: p.wrap, dist: [0.0; 4], behind: false, z: p.z }, &b);
            }
            _ => {
                let t = self.boxed(list, self.width);
                self.later.push(t);
            }
        }
    }

    /// The drawing of an object in a box of this size.
    fn drawing(&mut self, e: El<'a>, (w, h): (f32, f32), chars: &Chars) -> Option<String> {
        match e.name() {
            "chart" => {
                let xml = e.attr("chartIDRef").and_then(|c| (self.parts.file)(c))?;
                let id = self.w.chart(String::from_utf8_lossy(&xml).into_owned());
                return Some(format!("<chart r:id=\"r{id}\"/>"));
            }
            "btn" | "checkBtn" | "radioBtn" | "comboBox" | "edit" | "listBox" => {
                let caption = match e.name() {
                    "edit" => e.child("text").map(|t| t.text()).unwrap_or_default(),
                    "comboBox" => e.attr_text("selectedValue").unwrap_or_default().to_string(),
                    _ => e.attr_text("caption").unwrap_or_default().to_string(),
                };
                let on = e.attr("value") == Some("CHECKED");
                let text = match e.name() {
                    "checkBtn" => format!("{} {caption}", if on { '☑' } else { '☐' }),
                    "radioBtn" => format!("{} {caption}", if on { '◉' } else { '○' }),
                    _ => caption,
                };
                let frame = !matches!(e.name(), "checkBtn" | "radioBtn");
                self.w.open();
                self.w.text(chars, &text);
                self.w.para(&Para { align: if e.name() == "btn" { "center" } else { "left" }, ..Para::default() }, chars);
                let t = self.w.close();
                return Some(Word::text_box(w, h, color(e.attr("backColor")).filter(|_| frame), frame.then_some((0.5, [128; 3])), [1.0, 2.0, 1.0, 2.0], false, &t));
            }
            _ => {}
        }
        // Its own coordinates, and where they are in the box.
        let org = size_of(e, "orgSz").unwrap_or((w, h));
        let m = matrix(e);
        let turn = m.b.atan2(m.a);
        let at = m.transform_xy(org.0 / 2.0, org.1 / 2.0);
        let (kx, ky) = ((m.a * m.a + m.b * m.b).sqrt(), (m.c * m.c + m.d * m.d).sqrt());
        let cur = (org.0 * kx, org.1 * ky);
        let bound = (cur.0 * turn.cos().abs() + cur.1 * turn.sin().abs(), cur.0 * turn.sin().abs() + cur.1 * turn.cos().abs());
        // The box is as large as what it bounds.
        let fit = (if bound.0 > 0.1 { w / bound.0 } else { 1.0 }, if bound.1 > 0.1 { h / bound.1 } else { 1.0 });
        let fit = if turn.abs() < 1e-3 { fit } else { (fit.0.min(fit.1), fit.0.min(fit.1)) };
        let m = m.concat(&Matrix::translate(-at.0, -at.1)).concat(&Matrix::scale(fit.0, fit.1)).concat(&Matrix::translate(w / 2.0, h / 2.0));
        let child = self.shape(e, &m, chars, 0)?;
        Some(format!("<wgp><grpSpPr><xfrm><off x=\"0\" y=\"0\"/><ext cx=\"{0}\" cy=\"{1}\"/><chOff x=\"0\" y=\"0\"/><chExt cx=\"{0}\" cy=\"{1}\"/></xfrm></grpSpPr>{child}</wgp>", emu(w), emu(h)))
    }

    /// A shape whose coordinates `m` maps to those of the drawing.
    fn shape(&mut self, e: El<'a>, m: &Matrix, chars: &Chars, depth: u32) -> Option<String> {
        let (ow, oh) = size_of(e, "orgSz").or_else(|| size_of(e, "sz"))?;
        if depth > 12 {
            return None;
        }
        if e.name() == "container" {
            let mut s = String::new();
            for c in e.elements().filter(|c| OBJECTS.contains(&c.name())) {
                let m = matrix(c).concat(m);
                s.push_str(&self.shape(c, &m, chars, depth + 1).unwrap_or_default());
            }
            return Some(s);
        }
        let turn = m.b.atan2(m.a);
        let kx = (m.a * m.a + m.b * m.b).sqrt();
        let ky = (m.a * m.d - m.b * m.c) / kx.max(1e-6);
        let flip = e.child("flip");
        let mirror = |n: &str| flip.and_then(|f| f.flag(n)).unwrap_or(false);
        let (w, h) = (ow * kx.abs(), oh * ky.abs());
        let (cx, cy) = m.transform_xy(ow / 2.0, oh / 2.0);
        let flips = format!("{}{}", if mirror("horizontal") { " flipH=\"1\"" } else { "" }, if mirror("vertical") != (ky < 0.0) { " flipV=\"1\"" } else { "" });
        let xfrm = format!("<xfrm rot=\"{}\"{flips}><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>", (turn.to_degrees() * 60_000.0) as i64, emu(cx - w / 2.0), emu(cy - h / 2.0), emu(w), emu(h));
        let pen = e.child("lineShape").filter(|l| l.attr("style") != Some("NONE")).map(|l| outline(l)).unwrap_or_else(|| "<ln><noFill/></ln>".into());
        if matches!(e.name(), "pic" | "ole" | "video") {
            let name = e.child("img").and_then(|i| i.attr("binaryItemIDRef")).or_else(|| e.attr("imageIDRef")).or_else(|| e.attr("binaryItemIDRef"))?;
            let id = self.picture(name)?;
            // What is cut off is in the coordinates of the whole picture.
            let crop = e.child("imgClip").zip(e.child("imgDim")).map_or(String::new(), |(c, d)| {
                let (dw, dh) = (unit(d, "dimwidth"), unit(d, "dimheight"));
                if dw <= 0.0 || dh <= 0.0 {
                    return String::new();
                }
                let k = |v: f32| (v.clamp(0.0, 0.99) * 100_000.0) as i32;
                format!("<srcRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/>", k(unit(c, "left") / dw), k(unit(c, "top") / dh), k(1.0 - unit(c, "right") / dw), k(1.0 - unit(c, "bottom") / dh))
            });
            return Some(format!("<pic><blipFill><blip r:embed=\"r{id}\"/>{crop}<stretch/></blipFill><spPr>{xfrm}<prstGeom prst=\"rect\"/>{pen}</spPr></pic>"));
        }
        let pt = |e: El, x: &str, y: &str| (unit(e, x), unit(e, y));
        let mut path = String::new();
        let go = |path: &mut String, name: &str, p: &[(f32, f32)]| {
            let _ = write!(path, "<{name}>");
            for (x, y) in p {
                let _ = write!(path, "<pt x=\"{}\" y=\"{}\"/>", emu(*x), emu(*y));
            }
            let _ = write!(path, "</{name}>");
        };
        let mut filled = true;
        let mut preset = String::new();
        match e.name() {
            "rect" | "textart" => {
                let r = e.num::<f32>("ratio").unwrap_or(0.0);
                preset = if r > 0.0 { format!("<prstGeom prst=\"roundRect\"><avLst><gd name=\"adj\" fmla=\"val {}\"/></avLst></prstGeom>", (r.min(50.0) * 1000.0) as i32) } else { "<prstGeom prst=\"rect\"/>".into() };
            }
            "ellipse" if e.flag("hasArcPr") != Some(true) => preset = "<prstGeom prst=\"ellipse\"/>".into(),
            "ellipse" | "arc" => {
                let c = e.child("center").map_or((0.0, 0.0), |c| pt(c, "x", "y"));
                let (a, b) = (e.child("ax1").map_or(c, |p| pt(p, "x", "y")), e.child("ax2").map_or(c, |p| pt(p, "x", "y")));
                let kind = e.attr("type").or_else(|| e.attr("arcType")).unwrap_or("NORMAL");
                filled = kind != "NORMAL";
                // A quarter of an ellipse from one axis to the other.
                let d = |p: (f32, f32)| (p.0 - c.0, p.1 - c.1);
                let (u, v) = (d(a), d(b));
                let k = 0.5523;
                go(&mut path, "moveTo", &[a]);
                go(&mut path, "cubicBezTo", &[(a.0 + v.0 * k, a.1 + v.1 * k), (b.0 + u.0 * k, b.1 + u.1 * k), b]);
                if kind == "PIE" {
                    go(&mut path, "lnTo", &[c]);
                }
                if kind != "NORMAL" {
                    path.push_str("<close/>");
                }
            }
            "line" | "connectLine" => {
                filled = false;
                let ends = ["startPt", "endPt"].map(|n| e.child(n).map_or((0.0, 0.0), |p| pt(p, "x", "y")));
                let curved = e.attr("type").is_some_and(|t| t.starts_with("ARC"));
                go(&mut path, "moveTo", &[ends[0]]);
                let bends: Vec<(f32, f32)> = e.child("controlPoints").into_iter().flat_map(|c| c.elements()).map(|p| pt(p, "x", "y")).collect();
                let stroke = e.attr("type").is_some_and(|t| t.starts_with("STROKE"));
                if bends.len() > 2 && !curved {
                    bends[1..bends.len() - 1].iter().for_each(|b| go(&mut path, "lnTo", &[*b]));
                } else if stroke && ends[0].0 != ends[1].0 && ends[0].1 != ends[1].1 {
                    // One corner, or two in the middle: the sides that it
                    // leaves and meets count from the top, clockwise.
                    let side = |n: &str| e.child(n).and_then(|p| p.num::<u32>("subjectIdx")).map_or(1, |i| i % 2);
                    match (side("startPt"), side("endPt")) {
                        (1, 0) => go(&mut path, "lnTo", &[(ends[1].0, ends[0].1)]),
                        (0, 1) => go(&mut path, "lnTo", &[(ends[0].0, ends[1].1)]),
                        _ => {
                            let x = (ends[0].0 + ends[1].0) / 2.0;
                            go(&mut path, "lnTo", &[(x, ends[0].1)]);
                            go(&mut path, "lnTo", &[(x, ends[1].1)]);
                        }
                    }
                }
                go(&mut path, "lnTo", &[ends[1]]);
            }
            "polygon" => {
                for (i, p) in e.elements().filter(|p| p.name() == "pt").enumerate() {
                    go(&mut path, if i == 0 { "moveTo" } else { "lnTo" }, &[pt(p, "x", "y")]);
                }
                path.push_str("<close/>");
            }
            "curve" => {
                let segs: Vec<(bool, (f32, f32), (f32, f32))> = e.elements().filter(|s| s.name() == "seg").map(|s| (s.attr("type") == Some("CURVE"), pt(s, "x1", "y1"), pt(s, "x2", "y2"))).collect();
                let points: Vec<(f32, f32)> = segs.first().map(|s| s.1).into_iter().chain(segs.iter().map(|s| s.2)).collect();
                let closed = points.len() > 2 && points.first() == points.last();
                for (i, s) in segs.iter().enumerate() {
                    if i == 0 {
                        go(&mut path, "moveTo", &[s.1]);
                    }
                    if s.0 {
                        // Smoothly through the points around it.
                        let n = points.len() - 1;
                        let before = if i > 0 { points[i - 1] } else if closed { points[n - 1] } else { s.1 };
                        let after = if i + 2 <= n { points[i + 2] } else if closed { points[1] } else { s.2 };
                        go(&mut path, "cubicBezTo", &[(s.1 .0 + (s.2 .0 - before.0) / 6.0, s.1 .1 + (s.2 .1 - before.1) / 6.0), (s.2 .0 - (after.0 - s.1 .0) / 6.0, s.2 .1 - (after.1 - s.1 .1) / 6.0), s.2]);
                    } else {
                        go(&mut path, "lnTo", &[s.2]);
                    }
                }
                if closed {
                    path.push_str("<close/>");
                }
                filled = closed;
            }
            _ => return None,
        }
        let geometry = if preset.is_empty() { format!("<custGeom><pathLst><path w=\"{}\" h=\"{}\"{}>{path}</path></pathLst></custGeom>", emu(ow).max(1), emu(oh).max(1), if filled { "" } else { " fill=\"none\"" }) } else { preset };
        let fill = e.child("fillBrush").map(|f| self.brush(f).0).filter(|f| !f.is_empty() && filled).unwrap_or_else(|| "<noFill/>".into());
        let shadow = e.child("shadow").filter(|s| s.attr("type").is_some_and(|t| t != "NONE") && s.num::<f32>("offsetX").is_some_and(|x| x.abs() < 5000.0)).map_or(String::new(), |s| {
            let (dx, dy) = (unit(s, "offsetX"), unit(s, "offsetY"));
            let c = color(s.attr("color")).unwrap_or([0xB2; 3]);
            format!("<effectLst><outerShdw blurRad=\"0\" dist=\"{}\" dir=\"{}\"><srgbClr val=\"{}\"/></outerShdw></effectLst>", emu((dx * dx + dy * dy).sqrt()), (dy.atan2(dx).to_degrees().rem_euclid(360.0) * 60_000.0) as i64, hex(c))
        });
        let mut text = String::new();
        if e.name() == "textart" {
            let t = e.attr_text("text").unwrap_or_default().replace(['\r', '␍'], "").replace('␊', "\n");
            let lines = t.lines().count().max(1) as f32;
            let longest = t.lines().map(|l| l.chars().map(|c| if c.is_ascii() { 0.55 } else { 1.0 }).sum::<f32>()).fold(1.0, f32::max);
            let size = (h / lines / 1.25).min(w / longest).clamp(2.0, 200.0);
            let face = e.child("textartPr").and_then(|p| p.attr("fontName")).unwrap_or("Batang");
            let c = e.child("fillBrush").and_then(|f| self.brush(f).1);
            let chars = Chars { font: face.into(), east: face.into(), size, color: c, ..chars.clone() };
            self.w.open();
            for l in t.lines() {
                self.w.text(&chars, l);
                self.w.para(&Para { align: "center", ..Para::default() }, &chars);
            }
            let t = self.w.close();
            return Some(format!("<wsp><spPr>{xfrm}<prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr><txbx><txbxContent>{t}</txbxContent></txbx><bodyPr lIns=\"0\" rIns=\"0\" tIns=\"0\" bIns=\"0\" anchor=\"ctr\"/></wsp>"));
        }
        if let Some((d, list)) = e.child("drawText").and_then(|d| Some((d, d.child("subList")?))) {
            let m = d.child("textMargin").map_or([2.83; 4], |m| ["top", "right", "bottom", "left"].map(|n| unit(m, n)));
            let t = self.boxed(list, w - m[1] - m[3]);
            let anchor = match list.attr("vertAlign") {
                Some("CENTER") => "ctr",
                Some("BOTTOM") => "b",
                _ => "t",
            };
            let turned = if list.attr("textDirection").is_some_and(|d| d != "HORIZONTAL") { " vert=\"eaVert\"" } else { "" };
            let i = m.map(emu);
            let _ = write!(text, "<txbx><txbxContent>{t}</txbxContent></txbx><bodyPr tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" lIns=\"{}\" anchor=\"{anchor}\"{turned}/>", i[0], i[1], i[2], i[3]);
        }
        Some(format!("<wsp><spPr>{xfrm}{geometry}{fill}{pen}{shadow}</spPr>{text}</wsp>"))
    }
}

/// Elements that are drawn at a place.
const OBJECTS: [&str; 18] = ["pic", "rect", "ellipse", "arc", "line", "connectLine", "polygon", "curve", "container", "ole", "video", "textart", "chart", "btn", "checkBtn", "radioBtn", "comboBox", "edit"];

/// What a paragraph has while it is read.
struct State {
    para: Para,
    /// The largest characters.
    size: f32,
    /// Something in its lines may be higher than they are.
    object: bool,
    text: bool,
    /// Nothing made the line of the paragraph needless.
    only: bool,
    chars: Chars,
    pitch: Pitch,
    /// Space after a table in the line.
    gap: f32,
}

/// The element that has the measures: the branch for readers that know the
/// unit, or the other, where they are doubled (as they are without both).
fn chosen(e: El) -> (El, bool) {
    let Some(s) = e.child("switch") else { return (e, true) };
    match s.child("case") {
        Some(c) => (c, false),
        None => (s.child("default").unwrap_or(e), true),
    }
}

fn size_of(e: El, n: &str) -> Option<(f32, f32)> {
    e.child(n).map(|s| (unit(s, "width").max(0.05), unit(s, "height").max(0.05)))
}

/// The matrices of a shape, one after the other.
fn matrix(e: El) -> Matrix {
    let mut all = Matrix::IDENTITY;
    let Some(r) = e.child("renderingInfo") else { return all };
    let list: Vec<El> = r.elements().collect();
    for m in list.into_iter().rev() {
        let v = |n: &str| m.num::<f32>(n).unwrap_or(0.0);
        let n = Matrix::new(v("e1"), v("e4"), v("e2"), v("e5"), v("e3") / 100.0, v("e6") / 100.0);
        if n.is_finite() {
            all = all.concat(&n);
        }
    }
    if all.is_finite() && (all.a * all.d - all.b * all.c).abs() > 1e-9 { all } else { Matrix::IDENTITY }
}

fn outline(l: El) -> String {
    let w = unit(l, "width").max(0.1);
    let c = color(l.attr("color")).unwrap_or([0; 3]);
    let dash = match l.attr("style") {
        Some("DASH") => "<prstDash val=\"dash\"/>",
        Some("DOT" | "CIRCLE") => "<prstDash val=\"sysDot\"/>",
        Some("DASH_DOT") => "<prstDash val=\"dashDot\"/>",
        Some("DASH_DOT_DOT") => "<prstDash val=\"lgDashDotDot\"/>",
        Some("LONG_DASH") => "<prstDash val=\"lgDash\"/>",
        _ => "",
    };
    let end = |tag: &str, n: &str| match l.attr(n) {
        Some("ARROW") => format!("<{tag} type=\"triangle\"/>"),
        Some("SPEAR") => format!("<{tag} type=\"stealth\"/>"),
        Some("CONCAVE_ARROW") => format!("<{tag} type=\"arrow\"/>"),
        Some("EMPTY_DIAMOND" | "FILLED_DIAMOND") => format!("<{tag} type=\"diamond\"/>"),
        Some("EMPTY_CIRCLE" | "FILLED_CIRCLE" | "EMPTY_BOX" | "FILLED_BOX") => format!("<{tag} type=\"oval\"/>"),
        _ => String::new(),
    };
    format!("<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill>{dash}{}{}</ln>", emu(w), hex(c), end("headEnd", "headStyle"), end("tailEnd", "tailStyle"))
}

fn suffix(v: Option<u32>) -> Option<char> {
    char::from_u32(v?).filter(|c| *c > ' ')
}

/// Where an object goes.
struct Place {
    inline: bool,
    size: (f32, f32),
    across: (&'static str, Spot),
    down: (&'static str, Spot),
    wrap: &'static str,
    behind: bool,
    dist: [f32; 4],
    z: u32,
}

impl Place {
    fn of(e: El, width: f32) -> Place {
        let sz = e.child("sz");
        let w = sz.map_or(50.0, |s| match s.attr("widthRelTo") {
            Some("ABSOLUTE") | None => unit(s, "width"),
            _ => s.num::<f32>("width").unwrap_or(10_000.0) / 10_000.0 * width,
        });
        let h = sz.map_or(20.0, |s| unit(s, "height"));
        let p = e.child("pos");
        let a = |n: &str| p.and_then(|p| p.attr(n)).unwrap_or("");
        let offset = |n: &str| p.map_or(0.0, |p| unit(p, n));
        let across = match a("horzRelTo") {
            "PAPER" => "page",
            "PAGE" => "margin",
            _ => "column",
        };
        let down = match a("vertRelTo") {
            "PAPER" => "page",
            "PAGE" => "margin",
            _ => "paragraph",
        };
        let x = match a("horzAlign") {
            "CENTER" => Spot::Align("center"),
            "RIGHT" | "OUTSIDE" => Spot::Align("right"),
            _ => Spot::At(offset("horzOffset")),
        };
        let y = match a("vertAlign") {
            "CENTER" if down != "paragraph" => Spot::Align("center"),
            "BOTTOM" | "OUTSIDE" if down != "paragraph" => Spot::Align("bottom"),
            _ => Spot::At(offset("vertOffset")),
        };
        let (wrap, behind) = match e.attr("textWrap") {
            Some("TOP_AND_BOTTOM") => ("TopAndBottom", false),
            Some("BEHIND_TEXT") => ("None", true),
            Some("IN_FRONT_OF_TEXT") => ("None", false),
            _ => ("Square", false),
        };
        let m = e.child("outMargin");
        let dist = ["top", "right", "bottom", "left"].map(|n| m.map_or(0.0, |m| unit(m, n)));
        Place { inline: a("treatAsChar") == "1", size: (w.max(0.1), h.max(0.1)), across: (across, x), down: (down, y), wrap, behind, dist, z: e.num("zOrder").unwrap_or(0) }
    }
}

#[cfg(test)]
mod tests {
    use super::number;

    #[test]
    fn numbers() {
        let n = |v, f| number(v, f);
        assert_eq!([n(3, "DIGIT"), n(3, "HANGUL_SYLLABLE"), n(14, "ROMAN_SMALL"), n(28, "LATIN_CAPITAL"), n(21, "CIRCLED_DIGIT"), n(115, "IDEOGRAPH"), n(2, "CIRCLED_HANGUL_SYLLABLE")], ["3", "다", "xiv", "AB", "㉑", "百十五", "㉯"]);
    }
}
