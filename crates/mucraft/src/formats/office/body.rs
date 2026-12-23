//! Text in DrawingML shapes (`txBody`): paragraphs with their list styles,
//! bullets and numbers, set into a box.

use super::dom::{is_on, El};
use super::draw::{draw_line, Draw};
use super::drawing::{color_in, emu, Colors, Rgba, EMU};
use super::fonts::Fonts;
use super::package::Rels;
use super::props::number;
use super::text::{Align, Caps, CharStyle, Line, LineStyle, Piece, Shaped, Spacing, Tab, TabAlign, Underline};
use crate::geom::{Matrix, Rect};
use std::sync::Arc;

/// What text is read with.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub fonts: &'a Fonts,
    pub colors: Colors<'a>,
    pub rels: &'a Rels,
    /// Number of the slide, for fields.
    pub slide: usize,
}

#[derive(Clone)]
struct RunFormat<'a> {
    size: f32,
    bold: bool,
    italic: bool,
    underline: Option<Underline>,
    strike: u8,
    caps: Caps,
    color: Rgba,
    latin: &'a str,
    east: &'a str,
    complex: &'a str,
    spacing: f32,
    baseline: f32,
    back: Option<[u8; 3]>,
    link: Option<Arc<str>>,
}

/// Where a `hlinkClick` element leads.
pub fn link(e: El, rels: &Rels) -> Option<Arc<str>> {
    let id = e.rel("id").filter(|i| !i.is_empty())?;
    match rels.part(Some(id)) {
        Some(p) => Some(format!("#{p}").into()),
        None => rels.address(Some(id)).cloned(),
    }
}

#[derive(Clone)]
enum Bullet<'a> {
    None,
    Char(&'a str),
    Number(&'a str, i32),
}

#[derive(Clone)]
struct ParaFormat<'a> {
    align: Align,
    left: f32,
    right: f32,
    first: f32,
    line: Spacing,
    /// Points, or a share of the line.
    before: (f32, bool),
    after: (f32, bool),
    tabs: Vec<Tab>,
    tab: f32,
    rtl: bool,
    bullet: Bullet<'a>,
    bullet_color: Option<Rgba>,
    bullet_size: (f32, bool),
    bullet_font: Option<&'a str>,
}

/// Room around the text and how it stands in the box, from `bodyPr`
/// elements, the nearest first.
pub struct BodyFormat {
    pub inset: [f32; 4],
    /// 0 top, 0.5 centre, 1 bottom.
    pub anchor: f32,
    pub centered: bool,
    pub wrap: bool,
    pub turn: f32,
    pub columns: (usize, f32),
    /// Scale of the text, and of the spaces between lines.
    pub scale: (f32, f32),
    /// The text is made as wide and as high as the box.
    pub stretch: bool,
    /// What the text goes around, from the corner of its area.
    pub holes: Vec<Rect>,
}

/// Where a line of text at `y` can be in a width with holes: its left and
/// right edge, and how far it has to move down for that.
pub fn around(holes: &[Rect], width: f32, y: f32, h: f32) -> (f32, f32, f32) {
    let least = (width / 3.0).min(36.0);
    let mut down = 0.0;
    for _ in 0..holes.len() * 2 {
        let top = y + down;
        let (mut x0, mut x1) = (0.0, width);
        let mut end = f32::MAX;
        for r in holes {
            // A little that reaches into the line does not count.
            if r.y1.min(top + h) - r.y0.max(top) < h * 0.2 || r.x1 <= x0 || r.x0 >= x1 {
                continue;
            }
            // The wider side of it.
            if r.x0 - x0 >= x1 - r.x1 { x1 = r.x0 } else { x0 = r.x1 }
            if x1 - x0 < least {
                end = end.min(r.y1);
            }
        }
        if end == f32::MAX {
            return (x0, x1, down);
        }
        down = (end - y).max(down + 0.5);
    }
    (0.0, width, down)
}

impl BodyFormat {
    pub fn new(chain: &[El]) -> BodyFormat {
        let get = |n: &str| chain.iter().find_map(|b| b.attr(n));
        let len = |n: &str, d: f32| get(n).and_then(|v| v.parse::<f32>().ok()).map_or(d, |v| v * EMU);
        let fit = chain.iter().find_map(|b| b.elements().find(|e| matches!(e.name(), "normAutofit" | "spAutoFit" | "noAutofit"))).filter(|e| e.name() == "normAutofit");
        let pct = |n: &str, d: f32| fit.and_then(|f| f.num::<f32>(n)).map_or(d, |v| v / 100_000.0);
        BodyFormat {
            inset: [len("lIns", 7.2), len("tIns", 3.6), len("rIns", 7.2), len("bIns", 3.6)],
            anchor: match get("anchor") {
                Some("ctr") => 0.5,
                Some("b") => 1.0,
                _ => 0.0,
            },
            centered: get("anchorCtr").is_some_and(is_on),
            wrap: get("wrap") != Some("none"),
            turn: match get("vert") {
                Some("vert" | "eaVert" | "wordArtVert") => 90.0,
                Some("vert270") => 270.0,
                _ => 0.0,
            } + get("rot").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0) / 60_000.0,
            columns: (get("numCol").and_then(|v| v.parse().ok()).unwrap_or(1).clamp(1, 16), len("spcCol", 0.0)),
            stretch: chain.iter().any(|b| b.child("stretch").is_some()),
            holes: chain.iter().flat_map(|b| b.elements()).filter(|e| e.name() == "madeHole").filter_map(|e| Some(Rect::new(e.num("l")?, e.num("t")?, e.num("r")?, e.num("b")?))).collect(),
            scale: (pct("fontScale", 1.0), 1.0 - pct("lnSpcReduction", 0.0)),
        }
    }
}

impl<'a> RunFormat<'a> {
    fn apply(&mut self, e: El<'a>, c: &Context<'a>) {
        if let Some(v) = e.num::<f32>("sz") {
            self.size = v / 100.0;
        }
        if let Some(v) = e.flag("b") {
            self.bold = v;
        }
        if let Some(v) = e.flag("i") {
            self.italic = v;
        }
        match e.attr("u") {
            None => {}
            Some("none") => self.underline = None,
            Some("dbl" | "wavyDbl") => self.underline = Some(Underline::Double),
            Some("heavy") => self.underline = Some(Underline::Thick),
            Some("dotted" | "dottedHeavy") => self.underline = Some(Underline::Dotted),
            Some("dash" | "dashHeavy" | "dashLong" | "dotDash" | "dotDotDash") => self.underline = Some(Underline::Dashed),
            Some("wavy" | "wavyHeavy") => self.underline = Some(Underline::Wave),
            Some(_) => self.underline = Some(Underline::Single),
        }
        match e.attr("strike") {
            None => {}
            Some("sngStrike") => self.strike = 1,
            Some("dblStrike") => self.strike = 2,
            _ => self.strike = 0,
        }
        match e.attr("cap") {
            None => {}
            Some("all") => self.caps = Caps::All,
            Some("small") => self.caps = Caps::Small,
            _ => self.caps = Caps::None,
        }
        if let Some(v) = e.num::<f32>("spc") {
            self.spacing = v / 100.0;
        }
        if let Some(v) = e.attr("baseline").and_then(|v| v.trim_end_matches('%').parse::<f32>().ok()) {
            self.baseline = v / 100_000.0;
        }
        for k in e.elements() {
            match k.name() {
                "solidFill" => self.color = color_in(k, &c.colors).unwrap_or(self.color),
                "gradFill" => {
                    if let Some(v) = k.child("gsLst").and_then(|l| l.elements().find_map(|g| color_in(g, &c.colors))) {
                        self.color = v;
                    }
                }
                "latin" => self.latin = theme_font(k, c, "latin").unwrap_or(self.latin),
                "ea" => self.east = theme_font(k, c, "ea").unwrap_or(self.east),
                "cs" => self.complex = theme_font(k, c, "cs").unwrap_or(self.complex),
                "highlight" => self.back = color_in(k, &c.colors).map(|c| c.0),
                "hlinkClick" => {
                    if k.rel("id").is_some_and(|i| !i.is_empty()) {
                        if let Some(v) = c.colors.scheme("hlink") {
                            self.color = (v, 1.0);
                        }
                        self.underline = Some(Underline::Single);
                        self.link = link(k, c.rels);
                    }
                }
                _ => {}
            }
        }
    }

    fn style(&self, c: &Context, scale: f32) -> Arc<CharStyle> {
        let face = c.fonts.face(self.latin, self.bold, self.italic);
        let other = |n: &str| if n.is_empty() { face.clone() } else { c.fonts.face(n, self.bold, self.italic) };
        let raised = self.baseline != 0.0;
        let size = (self.size * scale).clamp(0.5, 4000.0);
        Arc::new(CharStyle {
            east: other(self.east),
            complex: other(self.complex),
            symbol: is_symbol(self.latin).then(|| self.latin.into()),
            serif: crate::render::fontsub::classify(self.latin, 0, None, 0.0).family == crate::render::fontsub::Family::Serif,
            size: if raised { size * 0.66 } else { size },
            color: self.color.0,
            alpha: self.color.1,
            underline: self.underline,
            underline_color: None,
            strike: self.strike,
            caps: self.caps,
            back: self.back,
            rise: self.baseline * size,
            spacing: self.spacing * scale,
            stretch: 1.0,
            link: self.link.clone(),
            field: None,
            changed: false,
            face,
        })
    }
}

fn is_symbol(f: &str) -> bool {
    matches!(f.to_ascii_lowercase().as_str(), "symbol" | "wingdings" | "wingdings 2" | "wingdings 3" | "webdings")
}

/// A typeface, with the theme's names (`+mj-lt`, …) resolved.
fn theme_font<'a>(e: El<'a>, c: &Context<'a>, script: &str) -> Option<&'a str> {
    let t = e.attr("typeface").filter(|t| !t.is_empty())?;
    match t.strip_prefix('+') {
        Some(n) => c.colors.theme.font(n.starts_with("mj"), script),
        None => Some(t),
    }
}

impl<'a> ParaFormat<'a> {
    fn apply(&mut self, e: El<'a>, c: &Context<'a>) {
        match e.attr("algn") {
            Some("l") => self.align = Align::Left,
            Some("ctr") => self.align = Align::Center,
            Some("r") => self.align = Align::Right,
            Some("just" | "justLow") => self.align = Align::Justify,
            Some("dist" | "thaiDist") => self.align = Align::Distribute,
            _ => {}
        }
        for (n, v) in [("marL", &mut self.left), ("marR", &mut self.right), ("indent", &mut self.first), ("defTabSz", &mut self.tab)] {
            if e.attr(n).is_some() {
                *v = emu(e, n);
            }
        }
        if let Some(v) = e.flag("rtl") {
            self.rtl = v;
        }
        // A length in points, or a share of something.
        let space = |k: El| -> Option<(f32, bool)> {
            let s = k.elements().next()?;
            let v = s.attr("val")?.trim_end_matches('%').parse::<f32>().ok()?;
            Some(if s.name() == "spcPts" { (v / 100.0, false) } else { (v / 100_000.0, true) })
        };
        for k in e.elements() {
            match k.name() {
                "lnSpc" => {
                    if let Some((v, share)) = space(k) {
                        self.line = if share { Spacing::Times(v.clamp(0.05, 20.0)) } else { Spacing::Exactly(v.max(0.5)) };
                    }
                }
                "spcBef" => self.before = space(k).unwrap_or(self.before),
                "spcAft" => self.after = space(k).unwrap_or(self.after),
                "buNone" => self.bullet = Bullet::None,
                "buChar" => self.bullet = Bullet::Char(k.attr("char").unwrap_or("•")),
                "buAutoNum" => self.bullet = Bullet::Number(k.attr("type").unwrap_or("arabicPeriod"), k.num("startAt").unwrap_or(1)),
                "buBlip" => self.bullet = Bullet::Char("•"),
                "buClrTx" => self.bullet_color = None,
                "buClr" => self.bullet_color = color_in(k, &c.colors),
                "buSzTx" => self.bullet_size = (1.0, true),
                "buSzPct" => self.bullet_size = (k.attr("val").and_then(|v| v.trim_end_matches('%').parse::<f32>().ok()).map_or(1.0, |v| if v > 400.0 { v / 100_000.0 } else { v / 100.0 }), true),
                "buSzPts" => self.bullet_size = (k.num::<f32>("val").unwrap_or(1800.0) / 100.0, false),
                "buFontTx" => self.bullet_font = None,
                "buFont" => self.bullet_font = theme_font(k, c, "latin"),
                "tabLst" => {
                    self.tabs = k
                        .elements()
                        .map(|t| Tab {
                            at: emu(t, "pos"),
                            align: match t.attr("algn") {
                                Some("ctr") => TabAlign::Center,
                                Some("r") => TabAlign::Right,
                                Some("dec") => TabAlign::Decimal,
                                _ => TabAlign::Left,
                            },
                            leader: None,
                        })
                        .collect();
                }
                _ => {}
            }
        }
    }
}

/// The number of a list item.
fn auto_number(n: i32, kind: &str) -> String {
    let (base, tail) = ["ParenBoth", "ParenR", "Period", "Plain", "Minus"].into_iter().find_map(|t| kind.strip_suffix(t).map(|b| (b, t))).unwrap_or((kind, "Plain"));
    let s = number(
        n,
        match base {
            "alphaLc" => "lowerLetter",
            "alphaUc" => "upperLetter",
            "romanLc" => "lowerRoman",
            "romanUc" => "upperRoman",
            "circleNumDb" | "circleNumWdWhite" | "circleNumWdBlack" => "decimalEnclosedCircle",
            _ => "decimal",
        },
    );
    match tail {
        "ParenBoth" => format!("({s})"),
        "ParenR" => format!("{s})"),
        "Period" => format!("{s}."),
        "Minus" => format!("- {s} -"),
        _ => s,
    }
}

/// Text laid out at some width.
pub struct Block {
    lines: Vec<(f32, Line)>,
    pub h: f32,
    /// Width that the lines use, up to the end of the longest.
    pub w: f32,
    /// Where the first of them starts.
    pub x: f32,
}

impl Block {
    /// Drawings with the top left corner at the origin.
    pub fn draws(self, x: f32, y: f32) -> Vec<Draw> {
        let mut out = Vec::new();
        for (dy, l) in self.lines {
            draw_line(&mut out, l, x, y + dy);
        }
        out
    }
}

/// How the text of a kind of shape starts out.
#[derive(Clone, Copy)]
pub struct Defaults {
    pub size: f32,
    pub color: Rgba,
    pub bold: bool,
    pub align: Align,
    pub major: bool,
}

impl Defaults {
    pub fn new(c: &Colors) -> Defaults {
        Defaults { size: 18.0, color: (c.scheme("tx1").unwrap_or([0; 3]), 1.0), bold: false, align: Align::Left, major: false }
    }
}

/// Sets the paragraphs of a text body. `styles` are the list styles it
/// inherits from, the most basic first.
pub fn set<'a>(c: &Context<'a>, body: El<'a>, styles: &[El<'a>], d: Defaults, width: f32, f: &BodyFormat) -> Block {
    let theme = c.colors.theme;
    let base_run = RunFormat {
        size: d.size,
        bold: d.bold,
        italic: false,
        underline: None,
        strike: 0,
        caps: Caps::None,
        color: d.color,
        latin: theme.font(d.major, "latin").unwrap_or("Arial"),
        east: theme.font(d.major, "ea").unwrap_or(""),
        complex: theme.font(d.major, "cs").unwrap_or(""),
        spacing: 0.0,
        baseline: 0.0,
        back: None,
        link: None,
    };
    let base_para = ParaFormat {
        align: d.align,
        left: 0.0,
        right: 0.0,
        first: 0.0,
        line: Spacing::Times(1.0),
        before: (0.0, false),
        after: (0.0, false),
        tabs: Vec::new(),
        tab: 72.0,
        rtl: false,
        bullet: Bullet::None,
        bullet_color: None,
        bullet_size: (1.0, true),
        bullet_font: None,
    };
    let (scale, tight) = f.scale;
    let mut lines: Vec<(f32, Line)> = Vec::new();
    let (mut y, mut used, mut left) = (0f32, 0f32, f32::MAX);
    let mut after = 0f32;
    // Number reached at each level, and the kind of list.
    let mut counts: Vec<(i32, &str)> = vec![(0, ""); 10];
    let own = body.child("lstStyle");
    for (i, p) in body.elements().filter(|e| e.name() == "p").enumerate() {
        let ppr = p.child("pPr");
        let level = ppr.and_then(|p| p.num::<usize>("lvl")).unwrap_or(0).min(8);
        let name = ["lvl1pPr", "lvl2pPr", "lvl3pPr", "lvl4pPr", "lvl5pPr", "lvl6pPr", "lvl7pPr", "lvl8pPr", "lvl9pPr"][level];
        let (mut pf, mut rf) = (base_para.clone(), base_run.clone());
        for s in styles.iter().chain(own.iter()) {
            for l in [s.child("defPPr"), s.child(name)].into_iter().flatten() {
                pf.apply(l, c);
                if let Some(r) = l.child("defRPr") {
                    rf.apply(r, c);
                }
            }
        }
        if let Some(x) = ppr {
            pf.apply(x, c);
        }
        let mut pieces: Vec<Piece> = Vec::new();
        let mut first: Option<RunFormat> = None;
        for k in p.content() {
            let mut r = rf.clone();
            if let Some(x) = k.child("rPr") {
                r.apply(x, c);
            }
            let text = match k.name() {
                "r" => k.child("t").map(|t| t.text()).unwrap_or_default(),
                "fld" if k.attr("type") == Some("slidenum") && c.slide > 0 => c.slide.to_string(),
                "fld" => k.child("t").map(|t| t.text()).unwrap_or_default(),
                "br" => {
                    pieces.push(Piece::Break(r.style(c, scale)));
                    continue;
                }
                "m" | "oMath" | "oMathPara" => {
                    let m = super::math::read(k);
                    let st = |italic: bool, s: f32| RunFormat { latin: "Cambria Math", italic, size: r.size * s, ..r.clone() }.style(c, scale);
                    pieces.push(super::math::object(c.fonts, &m, &st, false));
                    continue;
                }
                _ => continue,
            };
            let st = r.style(c, scale);
            first.get_or_insert(r);
            let mut parts = text.split('\t');
            pieces.push(Piece::Text(st.clone(), parts.next().unwrap_or("").replace('\u{B}', "\n")));
            for t in parts {
                pieces.push(Piece::Tab(st.clone()));
                pieces.push(Piece::Text(st.clone(), t.to_string()));
            }
        }
        let mut end = rf.clone();
        if let Some(x) = p.child("endParaRPr") {
            end.apply(x, c);
        }
        let empty = pieces.is_empty();
        let lead = first.unwrap_or_else(|| end.clone());
        // Numbers go on while the list does.
        for k in counts.iter_mut().skip(level + 1) {
            *k = (0, "");
        }
        let label = match &pf.bullet {
            _ if empty => None,
            Bullet::None => {
                counts[level] = (0, "");
                None
            }
            Bullet::Char(s) => {
                counts[level] = (0, "");
                Some(s.to_string())
            }
            Bullet::Number(kind, start) => {
                let n = &mut counts[level];
                *n = if n.1 == *kind && n.0 > 0 { (n.0 + 1, kind) } else { (*start, kind) };
                Some(auto_number(n.0, kind))
            }
        };
        if let Some(text) = label {
            let mut b = RunFormat { link: None, underline: None, strike: 0, baseline: 0.0, back: None, caps: Caps::None, spacing: 0.0, ..lead.clone() };
            b.color = pf.bullet_color.unwrap_or(b.color);
            b.size = if pf.bullet_size.1 { b.size * pf.bullet_size.0 } else { pf.bullet_size.0 };
            if let (Some(n), Bullet::Char(_)) = (pf.bullet_font, &pf.bullet) {
                b.latin = n;
                b.bold = false;
                b.italic = false;
            }
            let st = b.style(c, scale);
            let mut head = vec![Piece::Text(st.clone(), super::dom::unescape(&text).into_owned())];
            if pf.first < 0.0 {
                head.push(Piece::Tab(st));
            }
            pieces.splice(0..0, head);
        }
        let line = match pf.line {
            Spacing::Times(v) => Spacing::Times(v * tight),
            Spacing::Exactly(v) => Spacing::Exactly(v * scale * tight),
            l => l,
        };
        let ls = LineStyle {
            align: pf.align,
            left: pf.left,
            right: pf.right,
            first: pf.first.max(-pf.left),
            line,
            tabs: pf.tabs.clone(),
            tab: pf.tab.max(1.0),
            rtl: pf.rtl,
            nowrap: !f.wrap,
            gap_above: true,
        };
        let end_style = if empty { end.style(c, scale) } else { lead.style(c, scale) };
        let shaped = Shaped::new(c.fonts, &pieces, &end_style, pf.rtl);
        let space = |(v, share): (f32, bool)| if share { v * end_style.size } else { v * scale };
        if i > 0 {
            y += after + space(pf.before) * tight;
        }
        let made = shaped.lines(&ls, &mut |at, h| if f.holes.is_empty() { (0.0, width, 0.0) } else { around(&f.holes, width, y + at, h) });
        after = space(pf.after) * tight;
        for l in made {
            used = used.max(l.left + l.width);
            left = left.min(l.left);
            let h = l.height;
            lines.push((y, l));
            y += h;
        }
    }
    Block { lines, h: y, w: used, x: left.min(used) }
}

/// Sets text in the box `area` (left, top, right, bottom) of a shape.
/// `formats` are its `bodyPr` elements, the nearest first.
pub fn fill<'a>(c: &Context<'a>, body: El<'a>, styles: &[El<'a>], formats: &[El<'a>], d: Defaults, area: [f32; 4]) -> Vec<Draw> {
    let f = BodyFormat::new(formats);
    let [l, t, r, b] = f.inset;
    let (bw, bh) = ((area[2] - area[0] - l - r).max(1.0), (area[3] - area[1] - t - b).max(1.0));
    let upright = (f.turn / 90.0).round() as i32 % 2 == 0;
    let (w, h) = if upright { (bw, bh) } else { (bh, bw) };
    let (cols, gap) = f.columns;
    let col = if cols > 1 { (w - gap * (cols - 1) as f32) / cols as f32 } else { w };
    let block = set(c, body, styles, d, col.max(1.0), &f);
    let (used, height, left) = (block.w - block.x, block.h, block.x);
    let mut items;
    let mut dy = (h - height) * f.anchor;
    if cols > 1 && height > h {
        // On to the next column where one is full.
        items = Vec::new();
        let (mut k, mut from) = (0usize, 0f32);
        for (y, l) in block.lines {
            if y + l.height - from > h + 0.5 && k + 1 < cols && y > from {
                k += 1;
                from = y;
            }
            draw_line(&mut items, l, k as f32 * (col + gap), y - from);
        }
        dy = 0.0;
    } else {
        items = block.draws(0.0, 0.0);
    }
    if items.is_empty() {
        return items;
    }
    let dx = if f.centered { (w - used) / 2.0 - left } else { 0.0 };
    let mut m = Matrix::translate(dx, dy);
    if f.stretch && used > 0.1 && height > 0.1 {
        m = Matrix::translate(-left, 0.0).concat(&Matrix::scale(w / used, h / height));
    }
    if f.turn != 0.0 {
        m = m.concat(&Matrix::translate(-w / 2.0, -h / 2.0)).concat(&Matrix::rotate(f.turn)).concat(&Matrix::translate(bw / 2.0, bh / 2.0));
    }
    vec![Draw::group(m.concat(&Matrix::translate(area[0] + l, area[1] + t)), items)]
}
