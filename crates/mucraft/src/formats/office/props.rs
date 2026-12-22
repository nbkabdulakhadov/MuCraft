//! WordprocessingML formatting: run and paragraph properties, the styles
//! they come from, and list numbering.

use super::dom::{is_on, Dom, El};
use super::drawing::{hex, Colors, Theme};
use super::text::{Align, Spacing, Tab, TabAlign, Underline};
use std::collections::HashMap;

/// Twentieths of a point.
pub const TWIP: f32 = 1.0 / 20.0;

pub fn twips(e: El, name: &str) -> Option<f32> {
    measure(e.attr(name)?)
}

/// A length in twips, or with a unit.
pub fn measure(v: &str) -> Option<f32> {
    let v = v.trim();
    if let Ok(n) = v.parse::<f32>() {
        return Some(n * TWIP);
    }
    let i = v.find(|c: char| c.is_ascii_alphabetic())?;
    let n: f32 = v[..i].parse().ok()?;
    Some(n * match &v[i..] {
        "pt" => 1.0,
        "in" => 72.0,
        "cm" => 28.3465,
        "mm" => 2.834_65,
        "pc" | "pi" => 12.0,
        "px" => 0.75,
        _ => return None,
    })
}

fn on(e: El) -> bool {
    e.attr("val").is_none_or(is_on)
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum VertAlign {
    #[default]
    None,
    Super,
    Sub,
}

/// Formatting of a run, with everything it inherits.
#[derive(Clone, Copy, Debug)]
pub struct RunProps<'a> {
    pub ascii: &'a str,
    pub hansi: &'a str,
    pub east: &'a str,
    pub cs: &'a str,
    pub bold: bool,
    pub italic: bool,
    pub bold_cs: bool,
    pub italic_cs: bool,
    pub size: f32,
    pub size_cs: f32,
    /// `None` is automatic.
    pub color: Option<[u8; 3]>,
    pub underline: Option<Underline>,
    pub underline_color: Option<[u8; 3]>,
    pub strike: bool,
    pub double_strike: bool,
    pub caps: bool,
    pub small_caps: bool,
    pub highlight: Option<[u8; 3]>,
    pub shade: Option<[u8; 3]>,
    pub vert: VertAlign,
    pub position: f32,
    pub spacing: f32,
    pub stretch: f32,
    pub hidden: bool,
    pub rtl: bool,
    /// Changed since the last version, which is shown.
    pub changed: bool,
}

impl Default for RunProps<'_> {
    fn default() -> Self {
        RunProps {
            ascii: "Times New Roman",
            hansi: "Times New Roman",
            east: "",
            cs: "Times New Roman",
            bold: false,
            italic: false,
            bold_cs: false,
            italic_cs: false,
            size: 10.0,
            size_cs: 10.0,
            color: None,
            underline: None,
            underline_color: None,
            strike: false,
            double_strike: false,
            caps: false,
            small_caps: false,
            highlight: None,
            shade: None,
            vert: VertAlign::None,
            position: 0.0,
            spacing: 0.0,
            stretch: 1.0,
            hidden: false,
            rtl: false,
            changed: false,
        }
    }
}

/// Shading: its colour, with patterns mixed in.
pub fn shading(e: El) -> Option<[u8; 3]> {
    let fill = e.attr("fill").filter(|f| *f != "auto").and_then(hex);
    let color = e.attr("color").filter(|f| *f != "auto").and_then(hex).unwrap_or([0; 3]);
    let k = match e.attr("val").unwrap_or("clear") {
        "clear" | "nil" => return fill,
        "solid" => 1.0,
        v => v.strip_prefix("pct").and_then(|p| p.parse::<f32>().ok()).map_or(0.3, |p| p / 100.0),
    };
    let back = fill.unwrap_or([255; 3]);
    Some(std::array::from_fn(|i| (back[i] as f32 + (color[i] as f32 - back[i] as f32) * k + 0.5) as u8))
}

pub fn highlight(name: &str) -> Option<[u8; 3]> {
    Some(match name {
        "yellow" => [255, 255, 0],
        "green" => [0, 255, 0],
        "cyan" => [0, 255, 255],
        "magenta" => [255, 0, 255],
        "blue" => [0, 0, 255],
        "red" => [255, 0, 0],
        "darkBlue" => [0, 0, 128],
        "darkCyan" => [0, 128, 128],
        "darkGreen" => [0, 128, 0],
        "darkMagenta" => [128, 0, 128],
        "darkRed" => [128, 0, 0],
        "darkYellow" => [128, 128, 0],
        "darkGray" => [128; 3],
        "lightGray" => [192; 3],
        "black" => [0; 3],
        "white" => [255; 3],
        _ => return None,
    })
}

impl<'a> RunProps<'a> {
    /// Applies the properties in an `rPr` element.
    pub fn apply(&mut self, rpr: El<'a>, theme: &'a Theme) {
        for e in rpr.elements() {
            match e.name() {
                "rFonts" => {
                    let pick = |theme_attr: &str, plain: &str, script: &str| -> Option<&'a str> {
                        if let Some(t) = e.attr(theme_attr) {
                            if let Some(f) = theme.font(t.starts_with("major"), script) {
                                return Some(f);
                            }
                        }
                        e.attr(plain).filter(|f| !f.is_empty())
                    };
                    self.ascii = pick("asciiTheme", "ascii", "latin").unwrap_or(self.ascii);
                    self.hansi = pick("hAnsiTheme", "hAnsi", "latin").unwrap_or(self.hansi);
                    self.east = pick("eastAsiaTheme", "eastAsia", "ea").unwrap_or(self.east);
                    self.cs = pick("cstheme", "cs", "cs").unwrap_or(self.cs);
                }
                "b" => self.bold = on(e),
                "i" => self.italic = on(e),
                "bCs" => self.bold_cs = on(e),
                "iCs" => self.italic_cs = on(e),
                "sz" => self.size = e.num::<f32>("val").map_or(self.size, |v| v / 2.0),
                "szCs" => self.size_cs = e.num::<f32>("val").map_or(self.size_cs, |v| v / 2.0),
                "color" => {
                    self.color = match e.attr("val") {
                        Some(v) if v != "auto" => hex(v),
                        // A theme colour without its value.
                        None => e.attr("themeColor").and_then(|n| Colors::plain(theme).scheme(n)),
                        _ => None,
                    }
                }
                "u" => {
                    self.underline = match e.attr("val").unwrap_or("single") {
                        "none" => None,
                        "double" | "wavyDouble" => Some(Underline::Double),
                        "thick" | "dashedHeavy" | "dashLongHeavy" | "dotDashHeavy" | "dotDotDashHeavy" | "dottedHeavy" => Some(Underline::Thick),
                        "dotted" => Some(Underline::Dotted),
                        "dash" | "dashLong" | "dotDash" | "dotDotDash" => Some(Underline::Dashed),
                        "wave" | "wavyHeavy" => Some(Underline::Wave),
                        _ => Some(Underline::Single),
                    };
                    self.underline_color = e.attr("color").filter(|c| *c != "auto").and_then(hex);
                }
                "strike" => self.strike = on(e),
                "dstrike" => self.double_strike = on(e),
                "caps" => self.caps = on(e),
                "smallCaps" => self.small_caps = on(e),
                "highlight" => self.highlight = e.attr("val").and_then(highlight),
                "shd" => self.shade = shading(e),
                "vertAlign" => {
                    self.vert = match e.attr("val") {
                        Some("superscript") => VertAlign::Super,
                        Some("subscript") => VertAlign::Sub,
                        _ => VertAlign::None,
                    }
                }
                "position" => self.position = e.num::<f32>("val").unwrap_or(0.0) / 2.0,
                "spacing" => self.spacing = twips(e, "val").unwrap_or(0.0),
                "w" => self.stretch = e.attr("val").and_then(|v| v.trim_end_matches('%').parse::<f32>().ok()).map_or(1.0, |v| (v / 100.0).clamp(0.01, 6.0)),
                "vanish" => self.hidden = on(e),
                "rtl" => self.rtl = on(e),
                _ => {}
            }
        }
    }

    /// Applies a character style: its on/off properties switch those of the
    /// paragraph's style.
    fn apply_toggling(&mut self, rpr: El<'a>, theme: &'a Theme, base: &RunProps<'a>) {
        self.apply(rpr, theme);
        for e in rpr.elements() {
            let (now, was) = match e.name() {
                "b" => (&mut self.bold, base.bold),
                "i" => (&mut self.italic, base.italic),
                "caps" => (&mut self.caps, base.caps),
                "smallCaps" => (&mut self.small_caps, base.small_caps),
                "strike" => (&mut self.strike, base.strike),
                _ => continue,
            };
            if on(e) {
                *now = !was;
            } else {
                *now = was;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    pub width: f32,
    pub color: [u8; 3],
    pub kind: BorderKind,
    /// Distance from the text.
    pub space: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BorderKind {
    Single,
    Double,
    Dotted,
    Dashed,
}

/// A border element; `Some(None)` when it says there is none.
pub fn border(e: El) -> Option<Border> {
    let kind = match e.attr("val")? {
        "nil" | "none" => return None,
        "double" | "triple" | "thinThickSmallGap" | "thickThinSmallGap" | "thinThickMediumGap" | "thickThinMediumGap" | "thinThickLargeGap" | "thickThinLargeGap" => BorderKind::Double,
        "dotted" => BorderKind::Dotted,
        "dashed" | "dashSmallGap" | "dotDash" | "dotDotDash" => BorderKind::Dashed,
        _ => BorderKind::Single,
    };
    Some(Border {
        width: (e.num::<f32>("sz").unwrap_or(4.0) / 8.0).clamp(0.25, 12.0),
        color: e.attr("color").filter(|c| *c != "auto").and_then(hex).unwrap_or([0; 3]),
        kind,
        space: e.num::<f32>("space").unwrap_or(0.0),
    })
}

/// Formatting of a paragraph, with everything it inherits.
#[derive(Clone, Debug)]
pub struct ParaProps<'a> {
    pub style: &'a str,
    pub align: Align,
    pub left: f32,
    pub right: f32,
    pub first: f32,
    pub before: f32,
    pub after: f32,
    /// Spacing as in web pages, which merges with the neighbour's.
    pub auto: (bool, bool),
    pub line: Spacing,
    pub tabs: Vec<Tab>,
    pub keep_next: bool,
    pub keep_lines: bool,
    pub page_break_before: bool,
    pub widow: bool,
    /// Lines may end within Korean words.
    pub break_words: bool,
    pub contextual: bool,
    /// List and level.
    pub num: Option<(i32, usize)>,
    /// Top, right, bottom, left, between.
    pub borders: [Option<Border>; 5],
    pub shade: Option<[u8; 3]>,
    pub rtl: bool,
    /// Level in the outline, from 1 (0: body text).
    pub outline: u8,
}

impl Default for ParaProps<'_> {
    fn default() -> Self {
        ParaProps {
            style: "",
            align: Align::Left,
            left: 0.0,
            right: 0.0,
            first: 0.0,
            before: 0.0,
            after: 0.0,
            auto: (false, false),
            line: Spacing::Times(1.0),
            tabs: Vec::new(),
            keep_next: false,
            keep_lines: false,
            page_break_before: false,
            widow: true,
            break_words: false,
            contextual: false,
            num: None,
            borders: [None; 5],
            shade: None,
            rtl: false,
            outline: 0,
        }
    }
}

impl<'a> ParaProps<'a> {
    /// Applies the properties in a `pPr` element. Indents of a list level
    /// come first, for the paragraph's own to go over them.
    pub fn apply(&mut self, ppr: El<'a>, lists: &Lists<'a>) {
        if let Some(n) = ppr.child("numPr") {
            let id = n.val("numId").and_then(|v| v.parse().ok());
            let level = n.val("ilvl").and_then(|v| v.parse().ok());
            self.num = match (id, self.num) {
                (Some(0), _) => None,
                (Some(id), _) => Some((id, level.unwrap_or(0).min(8))),
                (None, Some((id, _))) => Some((id, level.unwrap_or(0).min(8))),
                _ => None,
            };
            if let Some((id, level)) = self.num {
                if let Some(p) = lists.level(id, level).and_then(|l| l.el.child("pPr")) {
                    self.apply_own(p);
                }
            } else if id == Some(0) {
                (self.left, self.first) = (0.0, 0.0);
            }
        }
        self.apply_own(ppr);
    }

    fn apply_own(&mut self, ppr: El<'a>) {
        for e in ppr.elements() {
            match e.name() {
                "jc" => {
                    self.align = match e.attr("val").unwrap_or("left") {
                        "center" => Align::Center,
                        "right" | "end" => Align::Right,
                        "both" => Align::Justify,
                        "distribute" | "thaiDistribute" => Align::Distribute,
                        _ => Align::Left,
                    }
                }
                "ind" => {
                    let get = |a: &str, b: &str| twips(e, a).or_else(|| twips(e, b));
                    if let Some(v) = get("start", "left") {
                        self.left = v;
                    }
                    if let Some(v) = get("end", "right") {
                        self.right = v;
                    }
                    if let Some(v) = twips(e, "firstLine") {
                        self.first = v;
                    }
                    if let Some(v) = twips(e, "hanging") {
                        self.first = -v;
                    }
                }
                "spacing" => {
                    if let Some(v) = twips(e, "before") {
                        self.before = v;
                    }
                    if let Some(v) = twips(e, "after") {
                        self.after = v;
                    }
                    if let Some(a) = e.flag("beforeAutospacing") {
                        self.auto.0 = a;
                    }
                    if let Some(a) = e.flag("afterAutospacing") {
                        self.auto.1 = a;
                    }
                    if let Some(v) = e.attr("line") {
                        self.line = match e.attr("lineRule") {
                            Some("exact") => Spacing::Exactly(measure(v).unwrap_or(12.0).max(0.5)),
                            Some("atLeast") => Spacing::AtLeast(measure(v).unwrap_or(0.0)),
                            _ => Spacing::Times(v.parse::<f32>().map_or(1.0, |v| (v / 240.0).clamp(0.06, 132.0))),
                        };
                    }
                }
                "tabs" => {
                    for t in e.elements() {
                        let Some(at) = twips(t, "pos") else { continue };
                        self.tabs.retain(|o| (o.at - at).abs() > 0.05);
                        let align = match t.attr("val").unwrap_or("left") {
                            "clear" => continue,
                            "center" => TabAlign::Center,
                            "right" | "end" => TabAlign::Right,
                            "decimal" => TabAlign::Decimal,
                            "bar" => TabAlign::Bar,
                            _ => TabAlign::Left,
                        };
                        let leader = match t.attr("leader") {
                            Some("dot") => Some('.'),
                            Some("hyphen") => Some('-'),
                            Some("underscore" | "heavy") => Some('_'),
                            Some("middleDot") => Some('·'),
                            _ => None,
                        };
                        self.tabs.push(Tab { at, align, leader });
                    }
                }
                "outlineLvl" => self.outline = e.num::<u8>("val").filter(|v| *v < 9).map_or(0, |v| v + 1),
                "keepNext" => self.keep_next = on(e),
                "keepLines" => self.keep_lines = on(e),
                "pageBreakBefore" => self.page_break_before = on(e),
                "widowControl" => self.widow = on(e),
                "wordWrap" => self.break_words = !on(e),
                "contextualSpacing" => self.contextual = on(e),
                "pBdr" => {
                    for b in e.elements() {
                        let i = match b.name() {
                            "top" => 0,
                            "right" | "end" => 1,
                            "bottom" => 2,
                            "left" | "start" => 3,
                            "between" => 4,
                            _ => continue,
                        };
                        self.borders[i] = border(b);
                    }
                }
                "shd" => self.shade = shading(e),
                "bidi" => self.rtl = on(e),
                _ => {}
            }
        }
    }
}

/// The styles part.
pub struct Styles<'a> {
    by_id: HashMap<&'a str, El<'a>>,
    run_defaults: Option<El<'a>>,
    para_defaults: Option<El<'a>>,
    default_para: Option<&'a str>,
    pub default_table: Option<&'a str>,
}

impl<'a> Styles<'a> {
    pub fn new(dom: Option<&'a Dom>) -> Styles<'a> {
        let mut s = Styles { by_id: HashMap::new(), run_defaults: None, para_defaults: None, default_para: None, default_table: None };
        let Some(root) = dom.map(|d| d.root()) else { return s };
        s.run_defaults = root.at(&["docDefaults", "rPrDefault", "rPr"]);
        s.para_defaults = root.at(&["docDefaults", "pPrDefault", "pPr"]);
        for e in root.elements().filter(|e| e.name() == "style") {
            let Some(id) = e.attr("styleId") else { continue };
            if e.flag("default") == Some(true) {
                match e.attr("type") {
                    Some("paragraph") => s.default_para = Some(id),
                    Some("table") => s.default_table = Some(id),
                    _ => {}
                }
            }
            s.by_id.insert(id, e);
        }
        s
    }

    /// A style and those it is based on, the most basic first.
    pub fn chain(&self, id: &str) -> Vec<El<'a>> {
        let mut v = Vec::new();
        let mut next = self.by_id.get(id).copied();
        while let Some(e) = next {
            if v.len() > 32 {
                break;
            }
            v.push(e);
            next = e.val("basedOn").and_then(|b| self.by_id.get(b)).copied();
        }
        v.reverse();
        v
    }

    /// What text has before any style.
    pub fn defaults(&self, theme: &'a Theme, lists: &Lists<'a>) -> (ParaProps<'a>, RunProps<'a>) {
        let (mut p, mut r) = (ParaProps::default(), RunProps::default());
        if let Some(e) = self.run_defaults {
            r.apply(e, theme);
        }
        if let Some(e) = self.para_defaults {
            p.apply(e, lists);
        }
        (p, r)
    }

    /// Applies a paragraph's style (the default one for `None`).
    pub fn apply_para(&self, id: Option<&'a str>, p: &mut ParaProps<'a>, r: &mut RunProps<'a>, theme: &'a Theme, lists: &Lists<'a>) {
        let named = id;
        let id = id.filter(|i| self.by_id.contains_key(i)).or(self.default_para);
        let Some(id) = id else {
            // Documents made from other formats have names only.
            p.style = named.unwrap_or(p.style);
            return;
        };
        p.style = id;
        for s in self.chain(id) {
            if let Some(e) = s.child("pPr") {
                p.apply(e, lists);
                // The level of a style is told by the list.
                if let (Some((n, _)), Some(np)) = (p.num, e.child("numPr")) {
                    if np.child("ilvl").is_none() {
                        if let Some(l) = s.attr("styleId").and_then(|id| lists.level_of_style(n, id)) {
                            p.num = Some((n, l));
                            if let Some(pp) = lists.level(n, l).and_then(|l| l.el.child("pPr")) {
                                p.apply_own(pp);
                                p.apply_own(e);
                            }
                        }
                    }
                }
            }
            if let Some(e) = s.child("rPr") {
                r.apply(e, theme);
            }
        }
    }

    pub fn apply_char(&self, id: &str, r: &mut RunProps<'a>, theme: &'a Theme) {
        let base = *r;
        for s in self.chain(id) {
            if let Some(e) = s.child("rPr") {
                r.apply_toggling(e, theme, &base);
            }
        }
    }
}

/// One level of a list.
#[derive(Clone, Copy)]
pub struct Level<'a> {
    pub el: El<'a>,
    start: i32,
}

impl<'a> Level<'a> {
    pub fn format(&self) -> &'a str {
        // Newer formats are wrapped in alternate content.
        self.el.val("numFmt").or_else(|| self.el.find("numFmt").and_then(|n| n.attr("val"))).unwrap_or("decimal")
    }
}

struct List<'a> {
    abstract_id: i32,
    levels: [Option<Level<'a>>; 9],
    /// Levels that this list starts anew, at its first use.
    restarts: [bool; 9],
}

/// The numbering part.
#[derive(Default)]
pub struct Lists<'a> {
    lists: HashMap<i32, List<'a>>,
}

impl<'a> Lists<'a> {
    pub fn new(dom: Option<&'a Dom>) -> Lists<'a> {
        let mut lists = HashMap::new();
        let Some(root) = dom.map(|d| d.root()) else { return Lists::default() };
        let mut abstracts: HashMap<i32, El<'a>> = HashMap::new();
        let mut by_style: HashMap<&str, i32> = HashMap::new();
        for e in root.elements().filter(|e| e.name() == "abstractNum") {
            let Some(id) = e.num::<i32>("abstractNumId") else { continue };
            abstracts.insert(id, e);
            if let Some(s) = e.val("styleLink") {
                by_style.insert(s, id);
            }
        }
        let levels = |e: El<'a>, into: &mut [Option<Level<'a>>; 9]| {
            for l in e.elements().filter(|l| l.name() == "lvl") {
                if let Some(slot) = l.num::<usize>("ilvl").and_then(|i| into.get_mut(i)) {
                    *slot = Some(Level { el: l, start: l.val("start").and_then(|v| v.parse().ok()).unwrap_or(0) });
                }
            }
        };
        for n in root.elements().filter(|e| e.name() == "num") {
            let (Some(id), Some(mut a)) = (n.num::<i32>("numId"), n.val("abstractNumId").and_then(|v| v.parse::<i32>().ok())) else { continue };
            // A list that takes its levels from a numbering style.
            if let Some(target) = abstracts.get(&a).and_then(|e| e.val("numStyleLink")).and_then(|s| by_style.get(s)) {
                a = *target;
            }
            let mut l = List { abstract_id: a, levels: [None; 9], restarts: [false; 9] };
            if let Some(e) = abstracts.get(&a) {
                levels(*e, &mut l.levels);
            }
            for o in n.elements().filter(|e| e.name() == "lvlOverride") {
                levels(o, &mut l.levels);
                if let (Some(i), Some(s)) = (o.num::<usize>("ilvl").filter(|i| *i < 9), o.val("startOverride").and_then(|v| v.parse().ok())) {
                    if let Some(lv) = &mut l.levels[i] {
                        lv.start = s;
                    }
                    l.restarts[i] = true;
                }
            }
            lists.insert(id, l);
        }
        Lists { lists }
    }

    pub fn level(&self, id: i32, level: usize) -> Option<Level<'a>> {
        *self.lists.get(&id)?.levels.get(level)?
    }

    fn level_of_style(&self, id: i32, style: &str) -> Option<usize> {
        self.lists.get(&id)?.levels.iter().position(|l| l.is_some_and(|l| l.el.val("pStyle") == Some(style)))
    }
}

/// Counts the numbers of lists through a document.
#[derive(Default)]
pub struct Counters {
    /// By abstract list: the current number of each level.
    now: HashMap<i32, [Option<i32>; 9]>,
    seen: std::collections::HashSet<i32>,
}

impl Counters {
    /// The label of the next paragraph of a list level, without bullets'
    /// symbol fonts resolved.
    pub fn next(&mut self, lists: &Lists, id: i32, level: usize) -> Option<String> {
        let list = lists.lists.get(&id)?;
        let lv = list.levels[level]?;
        let c = self.now.entry(list.abstract_id).or_default();
        if self.seen.insert(id) {
            for (i, r) in list.restarts.iter().enumerate() {
                if *r {
                    c[i] = None;
                }
            }
        }
        c[level] = Some(c[level].map_or(lv.start, |v| v + 1));
        for (i, v) in c.iter_mut().enumerate().skip(level + 1) {
            // Deeper levels start again, unless told to go on.
            let restart = list.levels[i].and_then(|l| l.el.val("lvlRestart")).and_then(|v| v.parse::<usize>().ok());
            if restart.is_none_or(|r| r != 0 && level < r) {
                *v = None;
            }
        }
        for i in 0..level {
            if c[i].is_none() {
                c[i] = Some(list.levels[i].map_or(1, |l| l.start));
            }
        }
        let text = lv.el.child("lvlText").and_then(|t| t.attr_text("val")).unwrap_or_default();
        if lv.format() == "bullet" {
            return Some(text.into_owned());
        }
        let legal = lv.el.child("isLgl").is_some_and(on);
        let mut out = String::new();
        let mut it = text.chars().peekable();
        while let Some(ch) = it.next() {
            match it.peek().and_then(|d| d.to_digit(10)).filter(|d| ch == '%' && (1..=9).contains(d)) {
                Some(d) => {
                    it.next();
                    let i = d as usize - 1;
                    let f = if legal && i < level { "decimal" } else { list.levels[i].map_or("decimal", |l| l.format()) };
                    out.push_str(&number(c[i].unwrap_or(1), f));
                }
                None => out.push(ch),
            }
        }
        Some(out)
    }
}

/// A number in one of the numbering formats.
pub fn number(n: i32, format: &str) -> String {
    let letters = |base: char, count: i32| {
        if n <= 0 {
            return String::new();
        }
        let c = char::from_u32(base as u32 + ((n - 1) % count) as u32).unwrap_or('?');
        std::iter::repeat_n(c, ((n - 1) / count + 1).min(64) as usize).collect::<String>()
    };
    match format {
        "none" => String::new(),
        "lowerLetter" => letters('a', 26),
        "upperLetter" => letters('A', 26),
        "lowerRoman" => roman(n).to_lowercase(),
        "upperRoman" => roman(n),
        "decimalZero" if (0..10).contains(&n) => format!("0{n}"),
        "ordinal" => {
            let s = match (n % 100, n % 10) {
                (11..=13, _) => "th",
                (_, 1) => "st",
                (_, 2) => "nd",
                (_, 3) => "rd",
                _ => "th",
            };
            format!("{n}{s}")
        }
        "russianLower" | "russianUpper" => {
            const L: &str = "абвгдежзиклмнопрстуфхцчшщэюя";
            let k = L.chars().count() as i32;
            let c = L.chars().nth(((n - 1).max(0) % k) as usize).unwrap();
            let s: String = std::iter::repeat_n(c, ((n - 1).max(0) / k + 1).min(64) as usize).collect();
            if format == "russianUpper" { s.to_uppercase() } else { s }
        }
        "chicago" => {
            let c = ['*', '†', '‡', '§'][((n - 1).max(0) % 4) as usize];
            std::iter::repeat_n(c, ((n - 1).max(0) / 4 + 1).min(16) as usize).collect()
        }
        "numberInDash" => format!("- {n} -"),
        "decimalEnclosedCircle" if (1..=20).contains(&n) => char::from_u32(0x2460 + n as u32 - 1).unwrap().to_string(),
        _ => n.to_string(),
    }
}

fn roman(n: i32) -> String {
    if !(1..=9999).contains(&n) {
        return n.to_string();
    }
    let mut n = n;
    let mut s = String::new();
    for (v, t) in [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")] {
        while n >= v {
            s.push_str(t);
            n -= v;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(number(27, "lowerLetter"), "aa");
        assert_eq!(number(1994, "upperRoman"), "MCMXCIV");
        assert_eq!(number(112, "ordinal"), "112th");
        assert_eq!(number(3, "decimalZero"), "03");
        assert_eq!(number(3, "russianLower"), "в");
    }

    #[test]
    fn list_labels() {
        let d = Dom::parse(
            br#"<w:numbering><w:abstractNum w:abstractNumId="0">
            <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="%1."/></w:lvl>
            <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1.%2)"/></w:lvl>
            </w:abstractNum><w:num w:numId="5"><w:abstractNumId w:val="0"/></w:num>
            <w:num w:numId="6"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="4"/></w:lvlOverride></w:num></w:numbering>"#
                .to_vec(),
        );
        let l = Lists::new(Some(&d));
        let mut c = Counters::default();
        let got: Vec<String> = [(5, 0), (5, 1), (5, 1), (5, 0), (5, 1), (6, 0), (6, 0)].iter().map(|&(i, v)| c.next(&l, i, v).unwrap()).collect();
        assert_eq!(got, ["I.", "I.a)", "I.b)", "II.", "II.a)", "IV.", "V."]);
    }

    #[test]
    fn styles_inherit_and_toggle() {
        let d = Dom::parse(
            br#"<w:styles><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults>
            <w:style w:type="paragraph" w:default="1" w:styleId="N"><w:pPr><w:spacing w:after="200" w:line="276" w:lineRule="auto"/></w:pPr></w:style>
            <w:style w:type="paragraph" w:styleId="H"><w:basedOn w:val="N"/><w:pPr><w:spacing w:before="240"/></w:pPr><w:rPr><w:b/></w:rPr></w:style>
            <w:style w:type="character" w:styleId="S"><w:rPr><w:b/><w:color w:val="FF0000"/></w:rPr></w:style></w:styles>"#
                .to_vec(),
        );
        let (theme, lists) = (Theme::parse(None), Lists::default());
        let s = Styles::new(Some(&d));
        let (mut p, mut r) = s.defaults(&theme, &lists);
        s.apply_para(Some("H"), &mut p, &mut r, &theme, &lists);
        assert_eq!((p.before, p.after, p.line), (12.0, 10.0, Spacing::Times(1.15)));
        assert!(r.bold && r.size == 11.0);
        s.apply_char("S", &mut r, &theme);
        assert!(!r.bold && r.color == Some([255, 0, 0]));
    }
}
