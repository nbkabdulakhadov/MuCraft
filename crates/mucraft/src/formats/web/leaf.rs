//! The sheets that a document is printed on, as its `@page` rules have them:
//! their size, what is around the text, and which rules are for which.

use super::color;
use super::css::{Decl, PageRule};
use super::style::*;
use super::value::{self, Size};
use super::{Paper, PT};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// One kind of sheet, in pixels.
pub struct Leaf {
    pub w: f32,
    pub h: f32,
    pub margin: [f32; 4],
    /// Border and padding.
    pub frame: [f32; 4],
    pub style: Rc<Style>,
    /// Quarters that the sheet is turned by.
    pub turn: i32,
    /// The paper that it is put on, made smaller where that is.
    pub paper: Option<(f32, f32)>,
}

impl Leaf {
    /// The room for the text.
    pub fn room(&self) -> (f32, f32) {
        let (m, f) = (&self.margin, &self.frame);
        (self.w - m[1] - m[3] - f[1] - f[3], self.h - m[0] - m[2] - f[0] - f[2])
    }

    /// How much smaller it is on its paper, and where it is there: in the
    /// middle.
    pub fn fit(&self) -> Option<(f32, f32, f32)> {
        let (w, h) = self.paper?;
        let k = (w / self.w).min(h / self.h).min(1.0);
        Some((k, (w - self.w * k) / 2.0, (h - self.h * k) / 2.0))
    }

    /// What is around the text.
    pub fn around(&self) -> [f32; 4] {
        std::array::from_fn(|i| self.margin[i] + self.frame[i])
    }
}

/// A side of a sheet of Chromium, which has whole 300ths of an inch, from one of whole points.
pub fn sheet(points: f32) -> f32 {
    (points / 0.24 - 0.01).round() * 0.24
}

/// Makes the sheets of a document.
pub struct Leaves<'a> {
    pub rules: &'a [PageRule],
    pub usual: Paper,
    /// The size is that of the reader, not that of the rules.
    pub given: bool,
    /// See [`crate::formats::Flow::chromium`].
    pub chromium: bool,
    /// Sheets of a size of their own are put on the paper of the reader.
    pub fits: bool,
    /// The style of the root of the document.
    pub root: Rc<Style>,
    pub metrics: &'a dyn Fn(&Font) -> (f32, f32),
    made: RefCell<HashMap<(Rc<str>, [bool; 3]), Rc<Leaf>>>,
}

impl<'a> Leaves<'a> {
    pub fn new(rules: &'a [PageRule], usual: Paper, given: bool, chromium: bool, root: Rc<Style>, metrics: &'a dyn Fn(&Font) -> (f32, f32)) -> Leaves<'a> {
        Leaves { rules, usual, given, chromium, fits: true, root, metrics, made: RefCell::default() }
    }

    /// Whether sheet `n`, from zero, is a left one.
    pub fn left(&self, n: usize) -> bool {
        (n % 2 == 1) != self.root.text.rtl
    }

    /// The rules for a sheet, the strongest last.
    pub fn rules_of(&self, n: usize, name: &str, blank: bool) -> Vec<&'a PageRule> {
        let mut list: Vec<((u32, u32), &PageRule)> = Vec::new();
        for r in self.rules.iter().filter(|r| r.name.is_empty() || r.name == name) {
            let mut weight = if r.name.is_empty() { 0 } else { 100 };
            let on = r.pseudo.split(':').map(str::trim).filter(|p| !p.is_empty()).all(|p| {
                weight += if matches!(p, "first" | "blank") { 10 } else { 1 };
                match p {
                    "first" => n == 0,
                    "blank" => blank,
                    "left" => self.left(n),
                    "right" => !self.left(n),
                    _ => false,
                }
            });
            if on {
                list.push(((r.layer, weight), r));
            }
        }
        list.sort_by_key(|r| r.0);
        list.into_iter().map(|r| r.1).collect()
    }

    /// The style of the page itself, from which what is in its margins
    /// takes its fonts.
    fn style(&self, decls: &[&Decl], (w, h): (f32, f32)) -> Style {
        let c = Context { rem: self.root.text.font.size, vw: w, vh: h, metrics: self.metrics, attr: &|_| None };
        let mut s = self.root.start();
        s.own.display = Display::Block;
        s.own.margin = self.usual.margin.map(|m| Size::Len(value::Len::Px(m / PT)));
        let list: Vec<&Decl> = decls.iter().copied().filter(|d| !matches!(&*d.name, "size" | "display" | "position" | "float" | "opacity" | "transform" | "content")).collect();
        s.apply(&list, &self.root, &c);
        s.settle(false);
        s
    }

    pub fn leaf(&self, n: usize, name: &Rc<str>, blank: bool) -> Rc<Leaf> {
        let key = (name.clone(), [n == 0, self.left(n), blank]);
        if let Some(l) = self.made.borrow().get(&key) {
            return l.clone();
        }
        let rules = self.rules_of(n, name, blank);
        let mut decls: Vec<&Decl> = rules.iter().flat_map(|r| &r.decls).collect();
        decls.sort_by_key(|d| d.important);
        let usual = (self.usual.w / PT, self.usual.h / PT);
        let em = self.root.text.font.size;
        let u = value::Units { em, rem: em, ex: em / 2.0, ch: em / 2.0, lh: em * 1.15, vw: usual.0, vh: usual.1, color: color::BLACK };
        let asked = decls.iter().rev().filter(|d| &*d.name == "size" && !d.vars).find_map(|d| paper_size(&d.value, usual, &u));
        let (mut w, mut h) = usual;
        let mut paper = None;
        if let Some(s) = asked {
            if self.chromium {
                if self.given {
                    // The paper lies as the sheet does.
                    let turned = s.0 != s.1 && w != h && (s.0 > s.1) != (w > h);
                    paper = Some(if turned { (h, w) } else { (w, h) });
                }
                let round = |v: f32| sheet((v * PT).round()) / PT;
                (w, h) = (round(s.0), round(s.1));
                if let Some(p) = paper.filter(|p| !self.fits || (p.0 - w).abs() < 0.5 && (p.1 - h).abs() < 0.5) {
                    // No other size, but for the rounding.
                    ((w, h), paper) = (p, None);
                }
            } else if !self.given {
                (w, h) = s;
            }
        }
        let given = self.given && paper.is_none();
        let least = if given { 1.0 } else { 40.0 };
        (w, h) = (w.clamp(least, 20_000.0), h.clamp(least, 20_000.0));
        let style = self.style(&decls, (w, h));
        let o = &style.own;
        let base = |i: usize| if i % 2 == 0 { h } else { w };
        let mut frame: [f32; 4] = std::array::from_fn(|i| o.border[i] + o.padding[i].of(base(i)).max(0.0));
        let mut margin = [0.0; 4];
        for (a, b, size, all) in [(3, 1, &o.width, w), (0, 2, &o.height, h)] {
            let get = |i: usize| if let Size::Len(l) = &o.margin[i] { Some(l.of(all)) } else { None };
            let (mut x, mut y) = (get(a), get(b));
            if let Size::Len(l) = size {
                // Auto margins share what is over.
                let whole = if o.border_box { 0.0 } else { frame[a] + frame[b] };
                let over = all - (l.of(all) + whole) - x.unwrap_or(0.0) - y.unwrap_or(0.0);
                match (x, y) {
                    (None, None) => (x, y) = (Some(over / 2.0), Some(over / 2.0)),
                    (None, _) => x = Some(over),
                    (_, None) => y = Some(over),
                    // The sheet itself is as large as they all are.
                    _ if !given => if a == 3 { w = all - over } else { h = all - over },
                    _ => {}
                }
            }
            (margin[a], margin[b]) = (x.unwrap_or(0.0).max(0.0), y.unwrap_or(0.0).max(0.0));
        }
        // Some room for the text remains.
        for (a, b, all) in [(3, 1, w), (0, 2, h)] {
            if margin[a] + margin[b] + frame[a] + frame[b] > all - 20.0 {
                (margin[a], margin[b], frame[a], frame[b]) = (0.0, 0.0, 0.0, 0.0);
            }
        }
        let turn = decls.iter().rev().find(|d| &*d.name == "page-orientation").and_then(|d| d.value.first()).and_then(|t| t.ident()).map_or(0, |v| match v {
            "rotate-left" => 3,
            "rotate-right" => 1,
            _ => 0,
        });
        let l = Rc::new(Leaf { w, h, margin, frame, style: Rc::new(style), turn, paper });
        self.made.borrow_mut().insert(key, l.clone());
        l
    }
}

/// What `size` says, if it says something of a size.
fn paper_size(v: &[super::css::Tok], usual: (f32, f32), u: &value::Units) -> Option<(f32, f32)> {
    let mut sides = Vec::new();
    let mut wide = None;
    let mut size = None;
    let mm = |a: f32, b: f32| Some((a * 96.0 / 25.4, b * 96.0 / 25.4));
    for t in v {
        let named = match t.ident() {
            Some("a0") => mm(841.0, 1189.0),
            Some("a1") => mm(594.0, 841.0),
            Some("a2") => mm(420.0, 594.0),
            Some("a3") => mm(297.0, 420.0),
            Some("a4") => mm(210.0, 297.0),
            Some("a5") => mm(148.0, 210.0),
            Some("a6") => mm(105.0, 148.0),
            Some("b4") => mm(250.0, 353.0),
            Some("b5") => mm(176.0, 250.0),
            Some("jis-b4") => mm(257.0, 364.0),
            Some("jis-b5") => mm(182.0, 257.0),
            Some("letter") => Some((816.0, 1056.0)),
            Some("legal") => Some((816.0, 1344.0)),
            Some("ledger" | "tabloid") => Some((1056.0, 1632.0)),
            _ => None,
        };
        match (named, t.ident()) {
            (Some(s), _) => size = Some(s),
            (_, Some("landscape")) => wide = Some(true),
            (_, Some("portrait")) => wide = Some(false),
            (_, Some("auto")) => size = Some(usual),
            _ => sides.extend(u.px(t).filter(|v| *v > 10.0)),
        }
    }
    if let Some(w) = sides.first() {
        size = Some((*w, *sides.last().unwrap()));
    }
    let (w, h) = size.or(wide.map(|_| usual))?;
    Some(if wide.is_some_and(|l| l != (w > h)) { (h, w) } else { (w, h) })
}
