//! What an element looks like: the properties after the cascade.

use super::color::{Color, BLACK, CLEAR};
use super::css::{split, Decl, Tok, Unit};
use super::value::*;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub families: Rc<[Rc<str>]>,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub stretch: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Times(f32),
    Px(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Case {
    None,
    Upper,
    Lower,
    Title,
}

/// Lines under, over or through text, and those of the elements around.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub under: bool,
    pub over: bool,
    pub through: bool,
    pub color: Color,
    pub kind: Pen,
    /// From the font unless it is said.
    pub width: Option<f32>,
    pub offset: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Pen {
    #[default]
    None,
    Hidden,
    Solid,
    Dotted,
    Dashed,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
    Wavy,
}

/// The part that children take over.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub color: Color,
    pub font: Rc<Font>,
    pub line_height: LineHeight,
    pub letter: f32,
    pub word: f32,
    pub align: Align,
    pub align_last: Option<Align>,
    pub indent: Len,
    /// Blocks go to the same side (as `<center>` has them).
    pub align_blocks: bool,
    /// Spaces become one, lines end where there is no room, and line
    /// breaks of the text count.
    pub collapse: bool,
    pub wrap: bool,
    pub newlines: bool,
    pub case: Case,
    pub rtl: bool,
    pub marker: Rc<str>,
    pub marker_image: Option<Image>,
    pub marker_inside: bool,
    pub visible: bool,
    pub quotes: Option<Rc<[(Rc<str>, Rc<str>)]>>,
    /// Lines may end within any word; or when a word is too long.
    pub break_all: bool,
    pub keep_all: bool,
    pub break_long: bool,
    /// 0 by tabs of that many spaces, 1 of that many pixels.
    pub tab: (f32, bool),
    pub orphans: u32,
    pub widows: u32,
    pub collapse_borders: bool,
    pub spacing: (f32, f32),
    pub caption_below: bool,
    pub hide_empty: bool,
    pub shadows: Rc<[Shadow]>,
    pub features: Rc<[([u8; 4], u32)]>,
    /// No ligatures and kerning where letters are set apart.
    pub small_caps: bool,
    pub lang: Rc<str>,
    pub vars: Vars,
    pub vertical: bool,
    pub stroke: Option<(f32, Color)>,
    pub fill: Option<Color>,
    /// Not from a property: the lines of elements around, and where the
    /// text leads to.
    pub rules: Rc<[Rule]>,
    pub link: Option<Arc<str>>,
    pub smooth: bool,
    /// The size of the font comes from a length, not from the usual one.
    pub sized: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Display {
    None,
    Contents,
    Block,
    FlowRoot,
    ListItem,
    #[default]
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Table,
    InlineTable,
    Row,
    RowGroup,
    HeadGroup,
    FootGroup,
    Cell,
    Column,
    ColumnGroup,
    Caption,
    Ruby,
    RubyText,
}

impl Display {
    pub fn inline(self) -> bool {
        matches!(self, Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable | Display::Ruby | Display::RubyText)
    }

    /// The same as a block, for floats and what is placed.
    fn blockified(self) -> Display {
        match self {
            Display::Inline | Display::InlineBlock | Display::Ruby | Display::RubyText => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            Display::Row | Display::RowGroup | Display::HeadGroup | Display::FootGroup | Display::Cell | Display::Column | Display::ColumnGroup | Display::Caption => Display::Block,
            d => d,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Side {
    #[default]
    None,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Text(Rc<str>),
    Counter(Rc<str>, Option<Rc<str>>, Rc<str>),
    Image(Image),
    Open,
    Close,
    /// The quotes count on, but are not shown.
    NoOpen,
    NoClose,
    /// The number or the name of what a link leads to.
    Target(Rc<str>, Rc<str>, Rc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Put {
    /// As the container says, or as is usual.
    #[default]
    Auto,
    Normal,
    Stretch,
    Start,
    End,
    Center,
    Baseline,
    LastBaseline,
    Between,
    Around,
    Evenly,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VAlign {
    Baseline,
    Sub,
    Super,
    Top,
    Bottom,
    TextTop,
    TextBottom,
    Middle,
    Raise(Len),
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Break {
    #[default]
    Auto,
    Page,
    Left,
    Right,
    Column,
    Avoid,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Gray(f32),
    Hue(f32),
    Invert(f32),
    Saturate(f32),
    Sepia(f32),
    Opacity(f32),
    Shadow(Shadow),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Clip {
    Inset([Len; 4], Box<[(Len, Len); 4]>),
    Circle(Option<Len>, (Len, Len)),
    Ellipse(Option<(Len, Len)>, (Len, Len)),
    Polygon(Vec<(Len, Len)>),
}

/// The part that is an element's own.
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub display: Display,
    pub position: Position,
    pub float: Side,
    pub clear: (bool, bool),
    /// Top, right, bottom, left; so are all of four.
    pub inset: [Size; 4],
    pub width: Size,
    pub height: Size,
    pub min_width: Size,
    pub min_height: Size,
    pub max_width: Size,
    pub max_height: Size,
    pub margin: [Size; 4],
    pub padding: [Len; 4],
    pub border: [f32; 4],
    pub pens: [Pen; 4],
    /// The colour of the text where it is not said.
    pub border_colors: [Option<Color>; 4],
    /// Top left, top right, bottom right, bottom left.
    pub radius: [(Len, Len); 4],
    pub border_image: Option<Rc<(Image, [f32; 4], bool, [Option<f32>; 4])>>,
    pub border_box: bool,
    pub back: Color,
    pub layers: Rc<[Layer]>,
    pub shadows: Rc<[Shadow]>,
    pub opacity: f32,
    pub hidden: bool,
    pub scrolls: bool,
    /// What goes beyond is cut off, but nothing else changes.
    pub only_cut: bool,
    pub steps: Rc<[Step]>,
    /// `translate`, `rotate` and `scale`, which come first.
    pub own_steps: [Option<Step>; 3],
    pub origin: (Len, Len),
    pub z: Option<i32>,
    pub valign: VAlign,
    pub content: Option<Rc<[Content]>>,
    pub reset: Rc<[(Rc<str>, i32)]>,
    pub increment: Rc<[(Rc<str>, i32)]>,
    pub set: Rc<[(Rc<str>, i32)]>,
    pub break_before: Break,
    pub break_after: Break,
    pub break_inside: Break,
    pub fit: ObjectFit,
    pub fit_at: (Len, Len),
    pub ratio: Option<f32>,
    pub outline: (f32, Pen, Option<Color>, f32),
    pub fixed_table: bool,
    pub filters: Rc<[Filter]>,
    pub blend: Rc<str>,
    pub clip: Option<Rc<Clip>>,
    pub ellipsis: bool,
    pub clamp: Option<u32>,
    pub decoration: Option<Rule>,
    pub isolate: bool,
    // Flexible boxes.
    pub column: bool,
    pub reverse: bool,
    pub wrap: bool,
    pub wrap_reverse: bool,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Option<Size>,
    pub order: i32,
    pub justify_content: Put,
    pub align_content: Put,
    pub justify_items: Put,
    pub align_items: Put,
    pub justify_self: Put,
    pub align_self: Put,
    /// Between rows and between columns; [`NORMAL`] when nothing is said.
    pub gap: (Len, Len),
    // Grids.
    pub rows: Rc<Tracks>,
    pub cols: Rc<Tracks>,
    pub areas: Rc<[Vec<Rc<str>>]>,
    pub auto_rows: Rc<[Track]>,
    pub auto_cols: Rc<[Track]>,
    pub by_column: bool,
    pub dense: bool,
    pub place: [Place; 4],
    // Columns of text.
    pub columns: Option<u32>,
    pub column_width: Option<f32>,
    pub column_rule: (f32, Pen, Option<Color>),
    pub span_all: bool,
    pub balance: bool,
    /// What is in the box has nothing to do with its size, and it is never
    /// cut.
    pub sized: bool,
    /// It was part of a line before it was placed elsewhere.
    pub flat: bool,
    pub page: Rc<str>,
    /// The box is drawn whole on each page that it is on.
    pub clone_box: bool,
    pub svg: Rc<[(Rc<str>, Rc<[Tok]>)]>,
    /// The margins over and under are those of the browser, which pages
    /// without a document type lose at the edges of their body and cells.
    pub usual: (bool, bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub text: Text,
    pub own: Own,
}

/// The variables of an element: mostly those of the one around it.
#[derive(Clone, Debug, Default)]
pub struct Vars(Rc<HashMap<Rc<str>, Rc<[Tok]>>>);

impl PartialEq for Vars {
    fn eq(&self, o: &Vars) -> bool {
        Rc::ptr_eq(&self.0, &o.0) || self.0 == o.0
    }
}

impl std::ops::Deref for Vars {
    type Target = HashMap<Rc<str>, Rc<[Tok]>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// The styles that were made last. Boxes that look the same have one
/// together: a style is larger than most of what is in a box.
#[derive(Default)]
pub struct Styles {
    last: VecDeque<Rc<Style>>,
    made: VecDeque<(Rc<Style>, [f32; 4], Rc<Style>)>,
}

impl Styles {
    const KEPT: usize = 16;

    /// This style, or an equal one that is there already.
    pub fn one(&mut self, s: Style) -> Rc<Style> {
        // What is an element's own differs sooner than its text.
        if let Some(l) = self.last.iter().find(|l| l.own == s.own && l.text == s.text) {
            return l.clone();
        }
        let s = Rc::new(s);
        self.last.push_front(s.clone());
        self.last.truncate(Self::KEPT);
        s
    }

    /// What `make` makes of a style and some numbers.
    pub fn from(&mut self, s: &Rc<Style>, n: [f32; 4], make: impl FnOnce(&Style) -> Style) -> Rc<Style> {
        if let Some(m) = self.made.iter().find(|m| Rc::ptr_eq(&m.0, s) && m.1 == n) {
            return m.2.clone();
        }
        let r = Rc::new(make(s));
        self.made.push_front((s.clone(), n, r.clone()));
        self.made.truncate(Self::KEPT);
        r
    }

    /// The style of text in a box.
    pub fn child(&mut self, s: &Rc<Style>) -> Rc<Style> {
        self.from(s, [0.0; 4], Style::child)
    }
}

impl Default for Text {
    fn default() -> Text {
        Text {
            color: BLACK,
            font: Rc::new(Font { families: Rc::new(["serif".into()]), size: 16.0, weight: 400, italic: false, stretch: 1.0 }),
            line_height: LineHeight::Normal,
            letter: 0.0,
            word: 0.0,
            align: Align::Start,
            align_last: None,
            indent: Len::Px(0.0),
            align_blocks: false,
            collapse: true,
            wrap: true,
            newlines: false,
            case: Case::None,
            rtl: false,
            marker: "disc".into(),
            marker_image: None,
            marker_inside: false,
            visible: true,
            quotes: None,
            break_all: false,
            keep_all: false,
            break_long: false,
            tab: (8.0, false),
            orphans: 2,
            widows: 2,
            collapse_borders: false,
            spacing: (0.0, 0.0),
            caption_below: false,
            hide_empty: false,
            shadows: Rc::new([]),
            features: Rc::new([]),
            small_caps: false,
            lang: "".into(),
            vars: Vars::default(),
            vertical: false,
            stroke: None,
            fill: None,
            rules: Rc::new([]),
            link: None,
            smooth: true,
            sized: false,
        }
    }
}

impl Default for Own {
    fn default() -> Own {
        // Its lists are in memory of their own: all have the same ones.
        thread_local!(static USUAL: Own = Own::usual());
        USUAL.with(|o| o.clone())
    }
}

impl Own {
    fn usual() -> Own {
        let zero = || (Len::Px(0.0), Len::Px(0.0));
        Own {
            display: Display::Inline,
            position: Position::Static,
            float: Side::None,
            clear: (false, false),
            inset: Default::default(),
            width: Size::Auto,
            height: Size::Auto,
            min_width: Size::Auto,
            min_height: Size::Auto,
            max_width: Size::Auto,
            max_height: Size::Auto,
            margin: std::array::from_fn(|_| Size::Len(Len::Px(0.0))),
            padding: Default::default(),
            // Three pixels, if there is a pen.
            border: [3.0; 4],
            pens: [Pen::None; 4],
            border_colors: [None; 4],
            radius: std::array::from_fn(|_| zero()),
            border_image: None,
            border_box: false,
            back: CLEAR,
            layers: Rc::new([]),
            shadows: Rc::new([]),
            opacity: 1.0,
            hidden: false,
            scrolls: false,
            only_cut: false,
            steps: Rc::new([]),
            own_steps: [None, None, None],
            origin: (Len::Pct(0.5), Len::Pct(0.5)),
            z: None,
            valign: VAlign::Baseline,
            content: None,
            reset: Rc::new([]),
            increment: Rc::new([]),
            set: Rc::new([]),
            break_before: Break::Auto,
            break_after: Break::Auto,
            break_inside: Break::Auto,
            fit: ObjectFit::Fill,
            fit_at: (Len::Pct(0.5), Len::Pct(0.5)),
            ratio: None,
            outline: (3.0, Pen::None, None, 0.0),
            fixed_table: false,
            filters: Rc::new([]),
            blend: "normal".into(),
            clip: None,
            ellipsis: false,
            clamp: None,
            decoration: None,
            isolate: false,
            column: false,
            reverse: false,
            wrap: false,
            wrap_reverse: false,
            grow: 0.0,
            shrink: 1.0,
            basis: None,
            order: 0,
            justify_content: Put::Normal,
            align_content: Put::Normal,
            justify_items: Put::Normal,
            align_items: Put::Normal,
            justify_self: Put::Auto,
            align_self: Put::Auto,
            gap: (Len::Px(NORMAL), Len::Px(NORMAL)),
            rows: Rc::default(),
            cols: Rc::default(),
            areas: Rc::new([]),
            auto_rows: Rc::new([]),
            auto_cols: Rc::new([]),
            by_column: false,
            dense: false,
            place: Default::default(),
            columns: None,
            column_width: None,
            column_rule: (3.0, Pen::None, None),
            span_all: false,
            balance: true,
            sized: false,
            flat: false,
            page: "".into(),
            clone_box: false,
            svg: Rc::new([]),
            usual: (false, false),
        }
    }
}

/// What styles are computed with.
/// The gap that is nothing but between the columns of text, a zero that can
/// be told from others.
pub const NORMAL: f32 = -0.0;

pub struct Context<'a> {
    /// The size of the root's font, and of the page.
    pub rem: f32,
    pub vw: f32,
    pub vh: f32,
    /// Widths of an x and a zero in a font, as parts of its size.
    pub metrics: &'a dyn Fn(&Font) -> (f32, f32),
    /// An attribute of the element.
    pub attr: &'a dyn Fn(&str) -> Option<String>,
}

const GENERIC: [&str; 12] = ["serif", "sans-serif", "monospace", "cursive", "fantasy", "system-ui", "ui-sans-serif", "ui-serif", "ui-monospace", "ui-rounded", "math", "emoji"];

fn one<T: Copy>(t: &[Tok], list: &[(&str, T)]) -> Option<T> {
    let n = t.first()?.ident()?;
    list.iter().find(|l| l.0 == n).map(|l| l.1)
}

/// Top, right, bottom, left from one to four values.
fn four<T: Clone>(v: &[T]) -> Option<[T; 4]> {
    Some(match v {
        [a] => [a.clone(), a.clone(), a.clone(), a.clone()],
        [a, b] => [a.clone(), b.clone(), a.clone(), b.clone()],
        [a, b, c] => [a.clone(), b.clone(), c.clone(), b.clone()],
        [a, b, c, d] => [a.clone(), b.clone(), c.clone(), d.clone()],
        _ => return None,
    })
}

const PENS: &[(&str, Pen)] = &[
    ("none", Pen::None), ("hidden", Pen::Hidden), ("solid", Pen::Solid), ("dotted", Pen::Dotted), ("dashed", Pen::Dashed), ("double", Pen::Double), //
    ("groove", Pen::Groove), ("ridge", Pen::Ridge), ("inset", Pen::Inset), ("outset", Pen::Outset), ("wavy", Pen::Wavy), ("auto", Pen::Solid),
];

const BREAKS: &[(&str, Break)] = &[
    ("auto", Break::Auto), ("always", Break::Page), ("page", Break::Page), ("all", Break::Page), ("left", Break::Left), ("right", Break::Right), //
    ("recto", Break::Right), ("verso", Break::Left), ("column", Break::Column), ("avoid", Break::Avoid), ("avoid-page", Break::Avoid), ("avoid-column", Break::Auto),
];

const DISPLAYS: &[(&str, Display)] = &[
    ("none", Display::None), ("contents", Display::Contents), ("block", Display::Block), ("flow-root", Display::FlowRoot), ("list-item", Display::ListItem), ("inline", Display::Inline), //
    ("inline-block", Display::InlineBlock), ("flex", Display::Flex), ("inline-flex", Display::InlineFlex), ("grid", Display::Grid), ("inline-grid", Display::InlineGrid), //
    ("table", Display::Table), ("inline-table", Display::InlineTable), ("table-row", Display::Row), ("table-row-group", Display::RowGroup), ("table-header-group", Display::HeadGroup), //
    ("table-footer-group", Display::FootGroup), ("table-cell", Display::Cell), ("table-column", Display::Column), ("table-column-group", Display::ColumnGroup), //
    ("table-caption", Display::Caption), ("-webkit-box", Display::Block), ("-webkit-inline-box", Display::InlineBlock), ("box", Display::Block), ("inline-box", Display::InlineBlock), //
    ("ruby", Display::Ruby), ("ruby-text", Display::RubyText), ("ruby-base", Display::Inline), ("run-in", Display::Block), ("flow", Display::Block), ("math", Display::Inline),
];

fn put(t: &[Tok]) -> Option<Put> {
    let t = match t {
        [a, rest @ ..] if a.is("safe") || a.is("unsafe") || a.is("first") || a.is("legacy") => rest,
        [a, b] if a.is("last") && b.is("baseline") => return Some(Put::LastBaseline),
        t => t,
    };
    one(
        t,
        &[
            ("auto", Put::Auto), ("normal", Put::Normal), ("stretch", Put::Stretch), ("start", Put::Start), ("flex-start", Put::Start), ("self-start", Put::Start), //
            ("end", Put::End), ("flex-end", Put::End), ("self-end", Put::End), ("center", Put::Center), ("baseline", Put::Baseline), ("space-between", Put::Between), //
            ("space-around", Put::Around), ("space-evenly", Put::Evenly), ("left", Put::Left), ("right", Put::Right),
        ],
    )
}

/// A number from a function, for colours.
pub fn plain_number(t: &Tok, full: f32) -> Option<f32> {
    let u = Units { em: 16.0, rem: 16.0, ex: 8.0, ch: 8.0, lh: 19.0, vw: 0.0, vh: 0.0, color: BLACK };
    u.number(t).map(|v| if full == 1.0 { v } else { v })
}

/// Whether a property is one that is known here.
pub fn knows(n: &str) -> bool {
    let mut s = Style { text: Text::default(), own: Own::default() };
    let c = Context { rem: 16.0, vw: 700.0, vh: 1000.0, metrics: &|_| (0.5, 0.5), attr: &|_| None };
    let base = s.clone();
    s.set(n, &[Tok::Ident("initial".into())], &base, &c) && !n.is_empty()
}

impl Style {
    pub fn root() -> Style {
        Style { text: Text::default(), own: Own::default() }
    }

    /// The style that a child starts from before any rule.
    pub fn child(&self) -> Style {
        let mut s = self.start();
        s.own.border = [0.0; 4];
        s.own.outline.0 = 0.0;
        s
    }

    /// The same for rules to be applied to: borders are as wide as they
    /// are when only their pen is said.
    pub fn start(&self) -> Style {
        Style { text: self.text.clone(), own: Own::default() }
    }

    fn units(&self, c: &Context) -> Units {
        let f = &self.text.font;
        let (ex, ch) = (c.metrics)(f);
        Units { em: f.size, rem: c.rem, ex: ex * f.size, ch: ch * f.size, lh: self.line_height(1.2), vw: c.vw, vh: c.vh, color: self.text.color }
    }

    /// The height of lines in pixels; `normal` is that of the font.
    pub fn line_height(&self, normal: f32) -> f32 {
        match self.text.line_height {
            LineHeight::Normal => normal * self.text.font.size,
            LineHeight::Times(v) => v * self.text.font.size,
            LineHeight::Px(v) => v,
        }
    }

    /// The colour of the border on a side.
    pub fn border_color(&self, i: usize) -> Color {
        // Raised and sunk ones are gray where nothing is said.
        let shaded = matches!(self.own.pens[i], Pen::Inset | Pen::Outset | Pen::Groove | Pen::Ridge);
        self.own.border_colors[i].unwrap_or(if shaded { [238, 238, 238, 255] } else { self.text.color })
    }

    /// Applies declarations, the strongest last.
    pub fn apply(&mut self, decls: &[&Decl], parent: &Style, c: &Context) {
        // Custom properties first, for others may ask for them.
        if decls.iter().any(|d| d.name.starts_with("--")) {
            let mut vars = (*self.text.vars).clone();
            for d in decls.iter().filter(|d| d.name.starts_with("--")) {
                match &d.value[..] {
                    [Tok::Ident(i)] if &**i == "initial" => {
                        vars.remove(&d.name);
                    }
                    [Tok::Ident(i)] if matches!(&**i, "inherit" | "unset") => {
                        if let Some(v) = parent.text.vars.get(&d.name) {
                            vars.insert(d.name.clone(), v.clone());
                        }
                    }
                    _ => {
                        vars.insert(d.name.clone(), d.value.clone());
                    }
                }
            }
            // Those that use others.
            let used: Vec<_> = decls.iter().filter(|d| d.vars && d.name.starts_with("--")).map(|d| d.name.clone()).collect();
            let all = vars.clone();
            for n in used {
                if let Some(v) = all.get(&n) {
                    match fill(v, &all, c, 0) {
                        Some(v) => vars.insert(n, v.into()),
                        None => vars.remove(&n),
                    };
                }
            }
            self.text.vars = Vars(Rc::new(vars));
        }
        let vars = self.text.vars.clone();
        let run = |s: &mut Style, d: &Decl| {
            if d.vars {
                if let Some(v) = fill(&d.value, &vars, c, 0) {
                    s.set(&d.name, &v, parent, c);
                }
            } else {
                s.set(&d.name, &d.value, parent, c);
            }
        };
        // The font's size decides what an em is, and the colour what
        // `currentcolor` is.
        let first = |n: &str| matches!(n, "font" | "font-size" | "font-family" | "font-weight" | "font-style" | "line-height" | "color" | "direction" | "writing-mode" | "all");
        decls.iter().filter(|d| first(&d.name)).for_each(|d| run(self, d));
        // Text of one width is a little smaller, unless its size is said.
        let fixed = |f: &Font| f.families.len() == 1 && &*f.families[0] == "monospace";
        let absolute = |t: &Tok| matches!(t, Tok::Dim(_, Unit::Px | Unit::Rem | Unit::Vw | Unit::Vh));
        let said = |t: &Tok| absolute(t) || matches!(t, Tok::Func(_, a) if a.iter().any(absolute));
        self.text.sized |= decls.iter().any(|d| matches!(&*d.name, "font-size" | "font") && (d.vars || d.value.iter().any(said)));
        let (now, was) = (fixed(&self.text.font), fixed(&parent.text.font));
        if now != was && !self.text.sized {
            self.font(|f| f.size *= if now { 13.0 / 16.0 } else { 16.0 / 13.0 });
        }
        // An em of the height of lines is that of the final size.
        let font = decls.iter().rposition(|d| *d.name == *"font").map_or(0, |i| i + 1);
        decls[font..].iter().filter(|d| *d.name == *"line-height").for_each(|d| run(self, d));
        decls.iter().filter(|d| !first(&d.name) && !d.name.starts_with("--")).for_each(|d| run(self, d));
    }

    /// What follows from other properties.
    pub fn settle(&mut self, root: bool) {
        let o = &mut self.own;
        for i in 0..4 {
            if matches!(o.pens[i], Pen::None | Pen::Hidden) {
                o.border[i] = 0.0;
            }
        }
        if matches!(o.outline.1, Pen::None | Pen::Hidden) {
            o.outline.0 = 0.0;
        }
        if matches!(o.position, Position::Absolute | Position::Fixed) {
            o.float = Side::None;
        }
        if o.float != Side::None || matches!(o.position, Position::Absolute | Position::Fixed) || root {
            o.flat = o.display.inline();
            o.display = o.display.blockified();
        }
        if let Some(mut r) = o.decoration.take() {
            if r.under || r.over || r.through {
                if r.kind == Pen::None {
                    r.kind = Pen::Solid;
                }
                let mut v = self.text.rules.to_vec();
                v.push(r);
                self.text.rules = v.into();
            }
        }
    }

    /// Sets a property; tells whether it is known.
    pub fn set(&mut self, name: &str, v: &[Tok], parent: &Style, c: &Context) -> bool {
        if let [Tok::Ident(i)] = v {
            let from = match &**i {
                "inherit" => Some(parent.clone()),
                "initial" => Some(Style::root()),
                "unset" | "revert" | "revert-layer" => Some(Style { text: parent.text.clone(), own: Own::default() }),
                _ => None,
            };
            if let Some(f) = from {
                return self.copy(name, &f);
            }
        }
        let u = self.units(c);
        self.value(name, v, parent, &u, c).is_some() || self.copy(name, &self.clone())
    }

    /// Takes a property from another style.
    fn copy(&mut self, name: &str, f: &Style) -> bool {
        let (t, o) = (&mut self.text, &mut self.own);
        let (ft, fo) = (&f.text, &f.own);
        macro_rules! take {
            ($($to:ident.$f:ident),+) => {{ $(take!(@ $to $f);)+ }};
            (@ t $f:ident) => { t.$f = ft.$f.clone() };
            (@ o $f:ident) => { o.$f = fo.$f.clone() };
        }
        let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|s| n.contains(s));
        match name {
            "all" => {
                let vars = t.vars.clone();
                *t = ft.clone();
                t.vars = vars;
                *o = fo.clone();
            }
            "color" => take!(t.color),
            "font" => take!(t.font, t.line_height),
            "font-size" => t.font = Rc::new(Font { size: ft.font.size, ..(*t.font).clone() }),
            "font-family" => t.font = Rc::new(Font { families: ft.font.families.clone(), ..(*t.font).clone() }),
            "font-weight" => t.font = Rc::new(Font { weight: ft.font.weight, ..(*t.font).clone() }),
            "font-style" => t.font = Rc::new(Font { italic: ft.font.italic, ..(*t.font).clone() }),
            "font-stretch" | "font-width" => t.font = Rc::new(Font { stretch: ft.font.stretch, ..(*t.font).clone() }),
            "line-height" => take!(t.line_height),
            "letter-spacing" => take!(t.letter),
            "word-spacing" => take!(t.word),
            "text-align" => take!(t.align, t.align_last, t.align_blocks),
            "text-align-last" => take!(t.align_last),
            "text-indent" => take!(t.indent),
            "white-space" | "white-space-collapse" | "text-wrap" | "text-wrap-mode" | "text-wrap-style" => take!(t.collapse, t.wrap, t.newlines),
            "text-transform" => take!(t.case),
            "direction" => take!(t.rtl),
            "unicode-bidi" => {}
            "list-style" | "list-style-type" | "list-style-image" | "list-style-position" => take!(t.marker, t.marker_image, t.marker_inside),
            "visibility" => take!(t.visible),
            "quotes" => take!(t.quotes),
            "word-break" | "overflow-wrap" | "word-wrap" | "line-break" | "hyphens" => take!(t.break_all, t.keep_all, t.break_long),
            "tab-size" => take!(t.tab),
            "orphans" => take!(t.orphans),
            "widows" => take!(t.widows),
            "border-collapse" => take!(t.collapse_borders),
            "border-spacing" => take!(t.spacing),
            "caption-side" => take!(t.caption_below),
            "empty-cells" => take!(t.hide_empty),
            "text-shadow" => take!(t.shadows),
            "font-variant" | "font-feature-settings" | "font-variant-caps" | "font-variant-numeric" | "font-variant-ligatures" | "font-kerning" | "font-variant-position" => take!(t.features, t.small_caps),
            "font-synthesis" | "font-optical-sizing" | "font-variation-settings" | "font-smoothing" | "text-rendering" | "print-color-adjust" | "color-adjust" | "text-size-adjust" | "font-display" => {}
            "image-rendering" => take!(t.smooth),
            "writing-mode" => take!(t.vertical),
            "-webkit-text-stroke" => take!(t.stroke),
            "-webkit-text-fill-color" => take!(t.fill),
            "display" => take!(o.display),
            "position" => take!(o.position),
            "float" => take!(o.float),
            "clear" => take!(o.clear),
            "top" | "right" | "bottom" | "left" => o.inset[side(name).unwrap()] = fo.inset[side(name).unwrap()].clone(),
            "inset" => take!(o.inset),
            "width" | "inline-size" => take!(o.width),
            "height" | "block-size" => take!(o.height),
            "min-width" => take!(o.min_width),
            "min-height" => take!(o.min_height),
            "max-width" => take!(o.max_width),
            "max-height" => take!(o.max_height),
            "margin" => take!(o.margin),
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => o.margin[side(name).unwrap()] = fo.margin[side(name).unwrap()].clone(),
            "padding" => take!(o.padding),
            "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => o.padding[side(name).unwrap()] = fo.padding[side(name).unwrap()].clone(),
            "margin-inline" | "margin-block" | "margin-inline-start" | "margin-inline-end" | "margin-block-start" | "margin-block-end" => take!(o.margin),
            "padding-inline" | "padding-block" | "padding-inline-start" | "padding-inline-end" | "padding-block-start" | "padding-block-end" => take!(o.padding),
            "border" => take!(o.border, o.pens, o.border_colors, o.border_image),
            "border-width" => take!(o.border),
            "border-style" => take!(o.pens),
            "border-color" => take!(o.border_colors),
            "border-radius" => take!(o.radius),
            "border-image" | "border-image-source" => take!(o.border_image),
            n if n.starts_with("border-") && side(n).is_some() && !n.contains("radius") => {
                let i = side(n).unwrap();
                if !n.ends_with("style") && !n.ends_with("color") {
                    o.border[i] = fo.border[i];
                }
                if !n.ends_with("width") && !n.ends_with("color") {
                    o.pens[i] = fo.pens[i];
                }
                if !n.ends_with("width") && !n.ends_with("style") {
                    o.border_colors[i] = fo.border_colors[i];
                }
            }
            n if n.starts_with("border-") && n.ends_with("radius") => take!(o.radius),
            "box-sizing" => take!(o.border_box),
            "background" => take!(o.back, o.layers),
            "background-color" => take!(o.back),
            "background-image" | "background-position" | "background-size" | "background-repeat" | "background-origin" | "background-clip" | "background-attachment" => take!(o.layers),
            "box-shadow" => take!(o.shadows),
            "opacity" => take!(o.opacity),
            "overflow" | "overflow-x" | "overflow-y" => take!(o.hidden, o.scrolls, o.only_cut),
            "transform" => take!(o.steps),
            "translate" | "rotate" | "scale" => take!(o.own_steps),
            "transform-origin" => take!(o.origin),
            "z-index" => take!(o.z),
            "vertical-align" => take!(o.valign),
            "content" => take!(o.content),
            "counter-reset" => take!(o.reset),
            "counter-increment" => take!(o.increment),
            "counter-set" => take!(o.set),
            "break-before" | "page-break-before" => take!(o.break_before),
            "break-after" | "page-break-after" => take!(o.break_after),
            "break-inside" | "page-break-inside" => take!(o.break_inside),
            "object-fit" => take!(o.fit),
            "object-position" => take!(o.fit_at),
            "aspect-ratio" => take!(o.ratio),
            "outline" | "outline-width" | "outline-style" | "outline-color" | "outline-offset" => take!(o.outline),
            "table-layout" => take!(o.fixed_table),
            "filter" => take!(o.filters),
            "backdrop-filter" | "will-change" | "cursor" | "pointer-events" | "user-select" | "transition" | "animation" | "animation-name" | "appearance" | "resize" | "scroll-behavior" => {}
            "contain" => take!(o.sized),
            "mix-blend-mode" => take!(o.blend),
            "isolation" => take!(o.isolate),
            "clip-path" => take!(o.clip),
            "text-overflow" => take!(o.ellipsis),
            "-webkit-line-clamp" | "line-clamp" => take!(o.clamp),
            "text-decoration" | "text-decoration-line" | "text-decoration-color" | "text-decoration-style" | "text-decoration-thickness" | "text-underline-offset" | "text-underline-position" => take!(o.decoration),
            "flex" => take!(o.grow, o.shrink, o.basis),
            "flex-grow" => take!(o.grow),
            "flex-shrink" => take!(o.shrink),
            "flex-basis" => take!(o.basis),
            "flex-direction" => take!(o.column, o.reverse),
            "flex-wrap" => take!(o.wrap, o.wrap_reverse),
            "flex-flow" => take!(o.column, o.reverse, o.wrap, o.wrap_reverse),
            "order" => take!(o.order),
            "justify-content" => take!(o.justify_content),
            "align-content" => take!(o.align_content),
            "place-content" => take!(o.align_content, o.justify_content),
            "justify-items" => take!(o.justify_items),
            "align-items" => take!(o.align_items),
            "place-items" => take!(o.align_items, o.justify_items),
            "justify-self" => take!(o.justify_self),
            "align-self" => take!(o.align_self),
            "place-self" => take!(o.align_self, o.justify_self),
            "gap" | "grid-gap" | "row-gap" | "column-gap" | "grid-row-gap" | "grid-column-gap" => take!(o.gap),
            "grid" | "grid-template" | "grid-template-rows" | "grid-template-columns" | "grid-template-areas" => take!(o.rows, o.cols, o.areas),
            "grid-auto-rows" => take!(o.auto_rows),
            "grid-auto-columns" => take!(o.auto_cols),
            "grid-auto-flow" => take!(o.by_column, o.dense),
            "grid-area" | "grid-row" | "grid-column" | "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => take!(o.place),
            "columns" => take!(o.columns, o.column_width),
            "column-count" => take!(o.columns),
            "column-width" => take!(o.column_width),
            "column-rule" | "column-rule-width" | "column-rule-style" | "column-rule-color" => take!(o.column_rule),
            "column-span" => take!(o.span_all),
            "column-fill" => take!(o.balance),
            "page" => take!(o.page),
            "box-decoration-break" => take!(o.clone_box),
            "fill" | "stroke" | "stroke-width" | "stroke-dasharray" | "stroke-linecap" | "stroke-linejoin" | "stroke-miterlimit" | "stroke-opacity" | "fill-opacity" | "fill-rule" | "stop-color" | "stop-opacity" | "text-anchor" => {}
            _ => return false,
        }
        true
    }

    fn font(&mut self, f: impl FnOnce(&mut Font)) {
        f(Rc::make_mut(&mut self.text.font));
    }

    fn value(&mut self, name: &str, v: &[Tok], parent: &Style, u: &Units, c: &Context) -> Option<()> {
        let first = v.first()?;
        let (t, o) = (&mut self.text, &mut self.own);
        let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|s| n.contains(s));
        let pen = |t: &Tok| one(std::slice::from_ref(t), PENS);
        let width = |t: &Tok| match t.ident() {
            Some("thin") => Some(1.0),
            Some("medium") => Some(3.0),
            Some("thick") => Some(5.0),
            // Lines have whole pixels, and at least one.
            _ => u.px(t).map(|v| if v <= 0.0 { 0.0 } else if v < 1.0 { v.max(0.5) } else { v }),
        };
        // Width, pen and colour in any order.
        let line = |v: &[Tok]| {
            let mut r = (3.0, Pen::None, None);
            for t in v {
                if let Some(p) = pen(t) {
                    r.1 = p;
                } else if let Some(w) = width(t) {
                    r.0 = w;
                } else {
                    r.2 = Some(u.color(t)?);
                }
            }
            Some(r)
        };
        // The start of a line is on the right for some scripts.
        let (start, end) = if t.rtl { (1, 3) } else { (3, 1) };
        match name {
            // ---- Text
            "color" => t.color = super::color::parse(first, parent.text.color)?,
            "font-size" => {
                let base = parent.text.font.size;
                let pu = Units { em: base, ..*u };
                let size = match first.ident() {
                    Some("smaller") => base / 1.2,
                    Some("larger") => base * 1.2,
                    Some(n) => {
                        const NAMES: [(&str, f32); 8] = [("xx-small", 9.0), ("x-small", 10.0), ("small", 13.0), ("medium", 16.0), ("large", 18.0), ("x-large", 24.0), ("xx-large", 32.0), ("xxx-large", 48.0)];
                        NAMES.iter().find(|s| s.0 == n)?.1
                    }
                    None => pu.len(first)?.of(base),
                };
                self.font(|f| f.size = size.clamp(0.0, 10_000.0));
            }
            "font-family" => {
                let families: Vec<Rc<str>> = split(v)
                    .filter_map(|p| match p {
                        [Tok::Str(s)] => Some(s.clone()),
                        p => {
                            let s: Vec<&str> = p.iter().filter_map(|t| t.ident()).collect();
                            (!s.is_empty()).then(|| s.join(" ").into())
                        }
                    })
                    .collect();
                if families.is_empty() {
                    return None;
                }
                // Browsers show fixed-width text smaller where nothing else is said.
                self.font(|f| f.families = families.into());
            }
            "font-weight" => {
                let base = parent.text.font.weight;
                let w = match first {
                    Tok::Num(v) => v.clamp(1.0, 1000.0) as u16,
                    t => match t.ident()? {
                        "normal" => 400,
                        "bold" => 700,
                        "bolder" => if base < 350 { 400 } else if base < 550 { 700 } else { 900 },
                        "lighter" => if base < 550 { 100 } else if base < 750 { 400 } else { 700 },
                        _ => return None,
                    },
                };
                self.font(|f| f.weight = w);
            }
            "font-style" => {
                let i = matches!(first.ident()?, "italic" | "oblique");
                self.font(|f| f.italic = i);
            }
            "font-stretch" | "font-width" => {
                let s = match first {
                    Tok::Pct(v) => *v,
                    t => one(std::slice::from_ref(t), &[("ultra-condensed", 0.5), ("extra-condensed", 0.625), ("condensed", 0.75), ("semi-condensed", 0.875), ("normal", 1.0), ("semi-expanded", 1.125), ("expanded", 1.25), ("extra-expanded", 1.5), ("ultra-expanded", 2.0)])?,
                };
                self.font(|f| f.stretch = s);
            }
            "font" => {
                if let Some("caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar") = first.ident() {
                    self.font(|f| *f = Font { families: Rc::new(["system-ui".into()]), size: 13.333, weight: 400, italic: false, stretch: 1.0 });
                    return Some(());
                }
                let size = v.iter().position(|t| u.len(t).is_some() && !matches!(t, Tok::Num(_)) || matches!(t.ident(), Some("smaller" | "larger" | "xx-small" | "x-small" | "small" | "medium" | "large" | "x-large" | "xx-large" | "xxx-large")))?;
                let mut rest = size + 1;
                self.text.line_height = LineHeight::Normal;
                self.font(|f| (f.weight, f.italic, f.stretch) = (400, false, 1.0));
                self.text.small_caps = false;
                for t in &v[..size] {
                    match t.ident() {
                        Some("italic" | "oblique") => self.font(|f| f.italic = true),
                        Some("small-caps") => self.text.small_caps = true,
                        Some("normal") => {}
                        _ => {
                            if self.value("font-weight", std::slice::from_ref(t), parent, u, c).is_none() {
                                self.value("font-stretch", std::slice::from_ref(t), parent, u, c)?;
                            }
                        }
                    }
                }
                self.value("font-size", &v[size..size + 1], parent, u, c)?;
                if v.get(rest) == Some(&Tok::Slash) {
                    let u = self.units(c);
                    self.value("line-height", &v[rest + 1..rest + 2], parent, &u, c)?;
                    rest += 2;
                }
                self.value("font-family", &v[rest..], parent, u, c)?;
            }
            "line-height" => {
                t.line_height = match first {
                    Tok::Ident(i) if &**i == "normal" => LineHeight::Normal,
                    Tok::Num(v) => LineHeight::Times(*v),
                    Tok::Pct(v) => LineHeight::Px(v * u.em),
                    f => match u.len(f) {
                        Some(l) => LineHeight::Px(l.of(u.em)),
                        None => LineHeight::Times(u.number(f)?),
                    },
                }
            }
            "letter-spacing" => t.letter = if first.is("normal") { 0.0 } else { u.len(first)?.of(u.em) },
            "word-spacing" => t.word = if first.is("normal") { 0.0 } else { u.len(first)?.of(u.em) },
            "text-align" => {
                t.align_blocks = first.ident().is_some_and(|n| matches!(n, "-webkit-center" | "-webkit-left" | "-webkit-right")) || first.is("match-parent") && t.align_blocks;
                t.align = one(
                    v,
                    &[
                        ("start", Align::Start), ("end", Align::End), ("left", Align::Left), ("right", Align::Right), ("center", Align::Center), ("justify", Align::Justify), //
                        ("center-block", Align::Center), ("match-parent", parent.text.align), ("-webkit-center", Align::Center), ("-internal-center", Align::Center), ("-webkit-right", Align::Right), ("-webkit-left", Align::Left),
                    ],
                )?;
            }
            "text-align-last" => t.align_last = one(v, &[("auto", None), ("start", Some(Align::Start)), ("end", Some(Align::End)), ("left", Some(Align::Left)), ("right", Some(Align::Right)), ("center", Some(Align::Center)), ("justify", Some(Align::Justify))])?,
            "text-indent" => t.indent = u.len(first)?,
            "white-space" => {
                (t.collapse, t.wrap, t.newlines) = one(v, &[("normal", (true, true, false)), ("nowrap", (true, false, false)), ("pre", (false, false, true)), ("pre-wrap", (false, true, true)), ("break-spaces", (false, true, true)), ("pre-line", (true, true, true)), ("collapse", (true, t.wrap, false)), ("preserve", (false, t.wrap, true))])?;
            }
            "white-space-collapse" => (t.collapse, t.newlines) = one(v, &[("collapse", (true, false)), ("preserve", (false, true)), ("preserve-breaks", (true, true)), ("break-spaces", (false, true))])?,
            "text-wrap" | "text-wrap-mode" => t.wrap = !first.is("nowrap"),
            "text-transform" => t.case = one(v, &[("none", Case::None), ("uppercase", Case::Upper), ("lowercase", Case::Lower), ("capitalize", Case::Title), ("full-width", Case::None)])?,
            "direction" => t.rtl = one(v, &[("ltr", false), ("rtl", true)])?,
            "writing-mode" => t.vertical = first.ident()?.starts_with("vertical") || first.ident()?.starts_with("sideways") || first.is("tb-rl"),
            "list-style-type" => {
                t.marker = match first {
                    Tok::Str(s) => format!("\"{s}").into(),
                    t => t.ident()?.into(),
                }
            }
            "list-style-image" => t.marker_image = u.image(first),
            "list-style-position" => t.marker_inside = one(v, &[("inside", true), ("outside", false)])?,
            "list-style" => {
                (t.marker, t.marker_image, t.marker_inside) = ("disc".into(), None, false);
                for tok in v {
                    match tok {
                        Tok::Ident(i) if &**i == "inside" => t.marker_inside = true,
                        Tok::Ident(i) if &**i == "outside" => {}
                        Tok::Ident(i) => t.marker = i.clone(),
                        Tok::Str(s) => t.marker = format!("\"{s}").into(),
                        tok => t.marker_image = u.image(tok),
                    }
                }
            }
            "visibility" => t.visible = first.is("visible"),
            "quotes" => {
                let s: Vec<Rc<str>> = v.iter().filter_map(|t| if let Tok::Str(s) = t { Some(s.clone()) } else { None }).collect();
                t.quotes = if first.is("auto") { None } else { Some(s.chunks_exact(2).map(|p| (p[0].clone(), p[1].clone())).collect()) };
            }
            "word-break" => {
                (t.break_all, t.keep_all) = (first.is("break-all"), first.is("keep-all"));
                t.break_long |= first.is("break-word");
            }
            "overflow-wrap" | "word-wrap" => t.break_long = matches!(first.ident()?, "break-word" | "anywhere"),
            "line-break" => t.break_long |= first.is("anywhere"),
            "hyphens" => {}
            "tab-size" => t.tab = if let Tok::Num(n) = first { (*n, false) } else { (u.px(first)?, true) },
            "orphans" => t.orphans = u.number(first)?.max(1.0) as u32,
            "widows" => t.widows = u.number(first)?.max(1.0) as u32,
            "border-collapse" => t.collapse_borders = one(v, &[("collapse", true), ("separate", false)])?,
            "border-spacing" => {
                let a = u.px(first)?;
                t.spacing = (a, v.get(1).and_then(|t| u.px(t)).unwrap_or(a));
            }
            "caption-side" => t.caption_below = matches!(first.ident()?, "bottom" | "block-end"),
            "empty-cells" => t.hide_empty = first.is("hide"),
            "text-shadow" => t.shadows = u.shadows(v).into(),
            "font-kerning" => t.features = feature(&t.features, &[(*b"kern", !first.is("none") as u32)]),
            "font-variant" | "font-variant-caps" | "font-variant-numeric" | "font-variant-ligatures" | "font-variant-position" => {
                for n in v.iter().filter_map(|t| t.ident()) {
                    let f: &[([u8; 4], u32)] = match n {
                        "small-caps" | "all-small-caps" => {
                            t.small_caps = true;
                            continue;
                        }
                        "normal" if name != "font-variant-numeric" && name != "font-variant-ligatures" => {
                            t.small_caps = false;
                            continue;
                        }
                        "lining-nums" => &[(*b"lnum", 1)],
                        "oldstyle-nums" => &[(*b"onum", 1)],
                        "tabular-nums" => &[(*b"tnum", 1)],
                        "proportional-nums" => &[(*b"pnum", 1)],
                        "diagonal-fractions" => &[(*b"frac", 1)],
                        "slashed-zero" => &[(*b"zero", 1)],
                        "ordinal" => &[(*b"ordn", 1)],
                        "super" => &[(*b"sups", 1)],
                        "sub" => &[(*b"subs", 1)],
                        "none" | "no-common-ligatures" => &[(*b"liga", 0), (*b"clig", 0)],
                        "discretionary-ligatures" => &[(*b"dlig", 1)],
                        "historical-ligatures" => &[(*b"hlig", 1)],
                        "no-contextual" => &[(*b"calt", 0)],
                        _ => continue,
                    };
                    t.features = feature(&t.features, f);
                }
            }
            "font-feature-settings" => {
                for p in split(v) {
                    let Some(Tok::Str(n)) = p.first() else { continue };
                    let Ok(tag) = <[u8; 4]>::try_from(n.as_bytes()) else { continue };
                    let on = match p.get(1) {
                        Some(Tok::Num(v)) => *v as u32,
                        Some(t) if t.is("off") => 0,
                        _ => 1,
                    };
                    t.features = feature(&t.features, &[(tag, on)]);
                }
            }
            "image-rendering" => t.smooth = !matches!(first.ident()?, "pixelated" | "crisp-edges" | "-webkit-optimize-contrast"),
            "-webkit-text-stroke" => t.stroke = Some((v.iter().find_map(width)?, v.iter().find_map(|t| u.color(t)).unwrap_or(t.color))),
            "-webkit-text-fill-color" => t.fill = Some(u.color(first)?),
            // ---- Boxes
            "display" => {
                let names: Vec<&str> = v.iter().filter_map(|t| t.ident()).collect();
                o.display = match names[..] {
                    [a] => one(v, DISPLAYS).or((a == "flow-root").then_some(Display::FlowRoot))?,
                    // Outer and inner kinds apart.
                    [a, b, ..] => {
                        let inline = a == "inline" || b == "inline";
                        let inner = if matches!(a, "inline" | "block") { b } else { a };
                        match (inner, inline) {
                            ("flex", false) => Display::Flex,
                            ("flex", true) => Display::InlineFlex,
                            ("grid", false) => Display::Grid,
                            ("grid", true) => Display::InlineGrid,
                            ("table", false) => Display::Table,
                            ("table", true) => Display::InlineTable,
                            ("flow-root", true) => Display::InlineBlock,
                            ("flow-root", false) => Display::FlowRoot,
                            ("list-item", _) => Display::ListItem,
                            (_, true) => Display::Inline,
                            _ => Display::Block,
                        }
                    }
                    _ => return None,
                }
            }
            "position" => o.position = one(v, &[("static", Position::Static), ("relative", Position::Relative), ("absolute", Position::Absolute), ("fixed", Position::Fixed), ("sticky", Position::Sticky), ("-webkit-sticky", Position::Sticky)])?,
            "float" => o.float = one(v, &[("none", Side::None), ("left", Side::Left), ("right", Side::Right), ("inline-start", if t.rtl { Side::Right } else { Side::Left }), ("inline-end", if t.rtl { Side::Left } else { Side::Right })])?,
            "clear" => o.clear = one(v, &[("none", (false, false)), ("left", (true, false)), ("right", (false, true)), ("both", (true, true)), ("inline-start", (!t.rtl, t.rtl)), ("inline-end", (t.rtl, !t.rtl))])?,
            "top" | "right" | "bottom" | "left" => o.inset[side(name)?] = u.size(first)?,
            "inset" => o.inset = four(&v.iter().map(|t| u.size(t)).collect::<Option<Vec<_>>>()?)?,
            "inset-inline" | "inset-block" => {
                let (a, b) = (u.size(first)?, u.size(v.get(1).unwrap_or(first))?);
                let (i, j) = if name == "inset-inline" { (start, end) } else { (0, 2) };
                (o.inset[i], o.inset[j]) = (a, b);
            }
            "inset-inline-start" => o.inset[start] = u.size(first)?,
            "inset-inline-end" => o.inset[end] = u.size(first)?,
            "inset-block-start" => o.inset[0] = u.size(first)?,
            "inset-block-end" => o.inset[2] = u.size(first)?,
            "width" | "inline-size" => o.width = u.size(first)?,
            "height" | "block-size" => o.height = u.size(first)?,
            "min-width" | "min-inline-size" => o.min_width = u.size(first)?,
            "min-height" | "min-block-size" => o.min_height = u.size(first)?,
            "max-width" | "max-inline-size" => o.max_width = u.size(first)?,
            "max-height" | "max-block-size" => o.max_height = u.size(first)?,
            "margin" => o.margin = four(&v.iter().map(|t| u.size(t)).collect::<Option<Vec<_>>>()?)?,
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => o.margin[side(name)?] = u.size(first)?,
            "margin-inline" | "margin-block" => {
                let (a, b) = (u.size(first)?, u.size(v.get(1).unwrap_or(first))?);
                let (i, j) = if name == "margin-inline" { (start, end) } else { (0, 2) };
                (o.margin[i], o.margin[j]) = (a, b);
            }
            "margin-inline-start" | "-webkit-margin-start" => o.margin[start] = u.size(first)?,
            "margin-inline-end" => o.margin[end] = u.size(first)?,
            "margin-block-start" => o.margin[0] = u.size(first)?,
            "margin-block-end" => o.margin[2] = u.size(first)?,
            "padding" => o.padding = four(&v.iter().map(|t| u.len(t)).collect::<Option<Vec<_>>>()?)?,
            "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => o.padding[side(name)?] = u.len(first)?,
            "padding-inline" | "padding-block" => {
                let (a, b) = (u.len(first)?, u.len(v.get(1).unwrap_or(first))?);
                let (i, j) = if name == "padding-inline" { (start, end) } else { (0, 2) };
                (o.padding[i], o.padding[j]) = (a, b);
            }
            "padding-inline-start" => o.padding[start] = u.len(first)?,
            "padding-inline-end" => o.padding[end] = u.len(first)?,
            "padding-block-start" => o.padding[0] = u.len(first)?,
            "padding-block-end" => o.padding[2] = u.len(first)?,
            "border" => {
                let (w, p, c) = line(v)?;
                (o.border, o.pens, o.border_colors, o.border_image) = ([w; 4], [p; 4], [c; 4], None);
            }
            "border-width" => o.border = four(&v.iter().map(width).collect::<Option<Vec<_>>>()?)?,
            "border-style" => o.pens = four(&v.iter().map(pen).collect::<Option<Vec<_>>>()?)?,
            "border-color" => o.border_colors = four(&v.iter().map(|t| u.color(t).map(Some)).collect::<Option<Vec<_>>>()?)?,
            "border-inline" | "border-block" | "border-inline-start" | "border-inline-end" | "border-block-start" | "border-block-end" => {
                let (w, p, c) = line(v)?;
                let sides: &[usize] = match name {
                    "border-inline" => &[1, 3],
                    "border-block" => &[0, 2],
                    "border-inline-start" => &[start],
                    "border-inline-end" => &[end],
                    "border-block-start" => &[0],
                    _ => &[2],
                };
                for &i in sides {
                    (o.border[i], o.pens[i], o.border_colors[i]) = (w, p, c);
                }
            }
            "border-radius" => {
                let mut p = v.split(|t| *t == Tok::Slash);
                let get = |t: &[Tok]| four(&t.iter().map(|t| u.len(t)).collect::<Option<Vec<_>>>()?);
                let a = get(p.next()?)?;
                let b = p.next().and_then(get).unwrap_or_else(|| a.clone());
                o.radius = std::array::from_fn(|i| (a[i].clone(), b[i].clone()));
            }
            "border-top-left-radius" | "border-top-right-radius" | "border-bottom-right-radius" | "border-bottom-left-radius" | "border-start-start-radius" | "border-start-end-radius" | "border-end-end-radius" | "border-end-start-radius" => {
                let i = match &name[7..name.len() - 7] {
                    "top-left" | "start-start" => 0,
                    "top-right" | "start-end" => 1,
                    "bottom-right" | "end-end" => 2,
                    _ => 3,
                };
                let a = u.len(first)?;
                o.radius[i] = (a.clone(), v.get(1).and_then(|t| u.len(t)).unwrap_or(a));
            }
            "border-image" | "border-image-source" => {
                o.border_image = u.image(first).map(|i| {
                    let mut p = v[1..].split(|t| *t == Tok::Slash);
                    let cut: Vec<f32> = p.next().unwrap_or(&[]).iter().filter_map(|t| if let Tok::Pct(v) = t { Some(-v) } else { u.number(t) }).collect();
                    let wide: Vec<Option<f32>> = p.next().unwrap_or(&[]).iter().map(|t| u.px(t).or(if let Tok::Num(n) = t { Some(-n) } else { None })).collect();
                    Rc::new((i, four(&cut).unwrap_or([-1.0; 4]), v.iter().any(|t| t.is("repeat") || t.is("round")), four(&wide).unwrap_or([None; 4])))
                })
            }
            n if n.starts_with("border-") && side(n).is_some() => {
                let i = side(n)?;
                if n.ends_with("-width") {
                    o.border[i] = width(first)?;
                } else if n.ends_with("-style") {
                    o.pens[i] = pen(first)?;
                } else if n.ends_with("-color") {
                    o.border_colors[i] = Some(u.color(first)?);
                } else {
                    (o.border[i], o.pens[i], o.border_colors[i]) = line(v)?;
                }
            }
            "box-sizing" => o.border_box = first.is("border-box"),
            "background-color" => o.back = u.color(first)?,
            "background" => {
                let mut layers = Vec::new();
                let mut back = CLEAR;
                for p in split(v) {
                    let mut l = Layer::default();
                    let mut place = Vec::new();
                    let mut areas = Vec::new();
                    let mut tile: Vec<&Tok> = Vec::new();
                    let slash = p.iter().position(|t| *t == Tok::Slash);
                    let mut after = 0;
                    for (i, t) in p.iter().enumerate() {
                        if slash.is_some_and(|s| i > s && i <= s + 2) {
                            let sized = matches!(t.ident(), Some("cover" | "contain" | "auto")) || u.len(t).is_some();
                            if sized && after < 2 {
                                after += 1;
                                continue;
                            }
                        }
                        match t {
                            Tok::Slash => {}
                            t if u.image(t).is_some() => l.image = u.image(t),
                            Tok::Ident(n) if matches!(&**n, "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "space" | "round") => tile.push(t),
                            Tok::Ident(n) if matches!(&**n, "border-box" | "padding-box" | "content-box" | "text") => areas.push(area(n)),
                            Tok::Ident(n) if matches!(&**n, "scroll" | "fixed" | "local" | "none") => {}
                            t if u.color(t).is_some() => back = u.color(t)?,
                            t => place.push(t.clone()),
                        }
                    }
                    if !place.is_empty() {
                        l.at = u.place(&place)?;
                    }
                    if let Some(s) = slash {
                        l.size = size(&p[s + 1..s + 1 + after.max(1).min(p.len() - s - 1)], u)?;
                    }
                    if !tile.is_empty() {
                        l.tiling = tiling(&tile);
                    }
                    if let Some(a) = areas.first() {
                        (l.origin, l.clip) = (*a, *areas.get(1).unwrap_or(a));
                    }
                    layers.push(l);
                }
                (o.back, o.layers) = (back, layers.into());
            }
            "background-image" | "background-position" | "background-size" | "background-repeat" | "background-origin" | "background-clip" | "background-position-x" | "background-position-y" => {
                let parts: Vec<&[Tok]> = split(v).collect();
                let mut l = o.layers.to_vec();
                if name == "background-image" {
                    l.resize(parts.len(), l.last().cloned().unwrap_or_default());
                } else if l.is_empty() {
                    l.resize(parts.len(), Layer::default());
                }
                for (i, l) in l.iter_mut().enumerate() {
                    let p = parts[i % parts.len()];
                    match name {
                        "background-image" => l.image = u.image(p.first()?),
                        "background-position" => l.at = u.place(p)?,
                        "background-position-x" => l.at.0 = u.place(p)?.0,
                        "background-position-y" => l.at.1 = match u.place(p)? {
                            (x, _) if !p[0].is("top") && !p[0].is("bottom") => x,
                            (_, y) => y,
                        },
                        "background-size" => l.size = size(p, u)?,
                        "background-repeat" => l.tiling = tiling(&p.iter().collect::<Vec<_>>()),
                        "background-origin" => l.origin = area(p.first()?.ident()?),
                        _ => l.clip = area(p.first()?.ident()?),
                    }
                }
                o.layers = l.into();
            }
            "box-shadow" => o.shadows = u.shadows(v).into(),
            "opacity" => o.opacity = u.number(first)?.clamp(0.0, 1.0),
            "overflow" | "overflow-x" | "overflow-y" => {
                let n = first.ident()?;
                o.hidden = n != "visible" || name != "overflow" && o.hidden;
                o.scrolls = matches!(n, "auto" | "scroll");
                o.only_cut = n == "clip";
            }
            "transform" => o.steps = u.steps(v).into(),
            "translate" => {
                let zero = Len::Px(0.0);
                o.own_steps[0] = u.len(first).map(|x| Step::Move(x, v.get(1).and_then(|t| u.len(t)).unwrap_or(zero)));
            }
            "rotate" => o.own_steps[1] = v.iter().find_map(|t| u.angle(t)).map(Step::Turn),
            "scale" => o.own_steps[2] = u.number(first).map(|x| Step::Scale(x, v.get(1).and_then(|t| u.number(t)).unwrap_or(x))),
            "transform-origin" => o.origin = u.place(&v[..v.len().min(2)])?,
            "z-index" => o.z = if let Tok::Num(n) = first { Some(*n as i32) } else { None },
            "vertical-align" => {
                o.valign = match first.ident() {
                    Some("baseline") => VAlign::Baseline,
                    Some("sub") => VAlign::Sub,
                    Some("super") => VAlign::Super,
                    Some("top") => VAlign::Top,
                    Some("bottom") => VAlign::Bottom,
                    Some("text-top") => VAlign::TextTop,
                    Some("text-bottom") => VAlign::TextBottom,
                    Some("middle" | "-webkit-middle") => VAlign::Middle,
                    Some(_) => return None,
                    None => VAlign::Raise(u.len(first)?),
                }
            }
            "content" => {
                o.content = match first.ident() {
                    Some("normal") => None,
                    Some("none") => Some(Rc::new([])),
                    _ => {
                        let end = v.iter().position(|t| *t == Tok::Slash).unwrap_or(v.len());
                        Some(v[..end].iter().filter_map(|t| content(t, u, c)).collect())
                    }
                }
            }
            "counter-reset" => o.reset = counters(v, 0),
            "counter-increment" => o.increment = counters(v, 1),
            "counter-set" => o.set = counters(v, 0),
            "break-before" | "page-break-before" => o.break_before = one(v, BREAKS)?,
            "break-after" | "page-break-after" => o.break_after = one(v, BREAKS)?,
            "break-inside" | "page-break-inside" => o.break_inside = one(v, BREAKS)?,
            "contain" => o.sized = v.iter().any(|t| t.is("size") || t.is("strict")),
            "object-fit" => o.fit = one(v, &[("fill", ObjectFit::Fill), ("contain", ObjectFit::Contain), ("cover", ObjectFit::Cover), ("none", ObjectFit::None), ("scale-down", ObjectFit::ScaleDown)])?,
            "object-position" => o.fit_at = u.place(v)?,
            "aspect-ratio" => {
                let n: Vec<f32> = v.iter().filter_map(|t| u.number(t)).collect();
                o.ratio = match n[..] {
                    [a, b, ..] if a > 0.0 && b > 0.0 => Some(a / b),
                    [a] if a > 0.0 => Some(a),
                    _ => None,
                }
            }
            "outline" => {
                let (w, p, c) = line(v)?;
                (o.outline.0, o.outline.1, o.outline.2) = (w, p, c);
            }
            "outline-width" => o.outline.0 = width(first)?,
            "outline-style" => o.outline.1 = pen(first)?,
            "outline-color" => o.outline.2 = u.color(first),
            "outline-offset" => o.outline.3 = u.px(first)?,
            "table-layout" => o.fixed_table = first.is("fixed"),
            "filter" => {
                o.filters = v
                    .iter()
                    .filter_map(|t| {
                        let Tok::Func(n, a) = t else { return None };
                        let num = a.first().and_then(|t| u.number(t)).unwrap_or(1.0);
                        Some(match &**n {
                            "blur" => Filter::Blur(u.px(a.first()?)?),
                            "brightness" => Filter::Brightness(num),
                            "contrast" => Filter::Contrast(num),
                            "grayscale" => Filter::Gray(num.min(1.0)),
                            "hue-rotate" => Filter::Hue(u.angle(a.first()?)?),
                            "invert" => Filter::Invert(num.min(1.0)),
                            "saturate" => Filter::Saturate(num),
                            "sepia" => Filter::Sepia(num.min(1.0)),
                            "opacity" => Filter::Opacity(num.min(1.0)),
                            "drop-shadow" => Filter::Shadow(u.shadows(a).pop()?),
                            _ => return None,
                        })
                    })
                    .collect()
            }
            "mix-blend-mode" => o.blend = first.ident()?.into(),
            "isolation" => o.isolate = first.is("isolate"),
            "clip-path" => o.clip = clip(first, u).map(Rc::new),
            "text-overflow" => o.ellipsis = v.iter().any(|t| t.is("ellipsis")),
            "-webkit-line-clamp" | "line-clamp" => o.clamp = if let Tok::Num(n) = first { Some(*n as u32) } else { None },
            "text-decoration" | "text-decoration-line" => {
                let mut r = match (name, o.decoration.take()) {
                    ("text-decoration-line", Some(r)) => Rule { under: false, over: false, through: false, ..r },
                    _ => Rule { under: false, over: false, through: false, color: t.fill.unwrap_or(t.color), kind: Pen::None, width: None, offset: None },
                };
                for tok in v {
                    match tok.ident() {
                        Some("underline") => r.under = true,
                        Some("overline") => r.over = true,
                        Some("line-through") => r.through = true,
                        _ => {
                            if let Some(p) = pen(tok).filter(|_| !tok.is("none") && !tok.is("auto")) {
                                r.kind = p;
                            } else if let Some(c) = u.color(tok) {
                                r.color = c;
                            } else if let Some(w) = u.len(tok) {
                                r.width = Some(w.of(u.em));
                            }
                        }
                    }
                }
                o.decoration = Some(r);
            }
            "text-decoration-color" | "text-decoration-style" | "text-decoration-thickness" | "text-underline-offset" => {
                let r = o.decoration.get_or_insert(Rule { under: false, over: false, through: false, color: t.color, kind: Pen::None, width: None, offset: None });
                match name {
                    "text-decoration-color" => r.color = u.color(first)?,
                    "text-decoration-style" => r.kind = pen(first)?,
                    "text-decoration-thickness" => r.width = u.len(first).map(|l| l.of(u.em)),
                    _ => r.offset = u.len(first).map(|l| l.of(u.em)),
                }
            }
            // ---- Flexible boxes and grids
            "flex" => {
                (o.grow, o.shrink, o.basis) = match first.ident() {
                    Some("none") => (0.0, 0.0, None),
                    Some("auto") if v.len() == 1 => (1.0, 1.0, None),
                    _ => {
                        let n: Vec<f32> = v.iter().filter_map(|t| if let Tok::Num(n) = t { Some(*n) } else { None }).collect();
                        let basis = v.iter().find_map(|t| if matches!(t, Tok::Num(_)) { None } else { u.size(t) });
                        let none = n.is_empty();
                        (n.first().copied().unwrap_or(1.0), n.get(1).copied().unwrap_or(1.0), basis.or((!none).then_some(Size::Len(Len::Px(0.0)))))
                    }
                }
            }
            "flex-grow" => o.grow = u.number(first)?.max(0.0),
            "flex-shrink" => o.shrink = u.number(first)?.max(0.0),
            "flex-basis" => o.basis = if first.is("content") { Some(Size::Max) } else { Some(u.size(first)?) },
            "flex-direction" => (o.column, o.reverse) = one(v, &[("row", (false, false)), ("row-reverse", (false, true)), ("column", (true, false)), ("column-reverse", (true, true))])?,
            "flex-wrap" => (o.wrap, o.wrap_reverse) = one(v, &[("nowrap", (false, false)), ("wrap", (true, false)), ("wrap-reverse", (true, true))])?,
            "flex-flow" => {
                for t in v {
                    let t = std::slice::from_ref(t);
                    if self.value("flex-direction", t, parent, u, c).is_none() {
                        self.value("flex-wrap", t, parent, u, c)?;
                    }
                }
            }
            "order" => o.order = u.number(first)? as i32,
            "justify-content" => o.justify_content = put(v)?,
            "align-content" => o.align_content = put(v)?,
            "justify-items" => o.justify_items = put(v)?,
            "align-items" => o.align_items = put(v)?,
            "justify-self" => o.justify_self = put(v)?,
            "align-self" => o.align_self = put(v)?,
            "place-content" => (o.align_content, o.justify_content) = (put(&v[..1])?, put(&v[v.len() - 1..])?),
            "place-items" => (o.align_items, o.justify_items) = (put(&v[..1])?, put(&v[v.len() - 1..])?),
            "place-self" => (o.align_self, o.justify_self) = (put(&v[..1])?, put(&v[v.len() - 1..])?),
            "gap" | "grid-gap" => {
                let one = |t: &Tok| if t.is("normal") { Some(Len::Px(0.0)) } else { u.len(t) };
                let a = one(first)?;
                o.gap = (a.clone(), v.get(1).and_then(one).unwrap_or(a));
            }
            "row-gap" | "grid-row-gap" => o.gap.0 = if first.is("normal") { Len::Px(NORMAL) } else { u.len(first)? },
            "column-gap" | "grid-column-gap" => o.gap.1 = if first.is("normal") { Len::Px(NORMAL) } else { u.len(first)? },
            "grid-template-columns" => o.cols = Rc::new(u.tracks(v)?),
            "grid-template-rows" => o.rows = Rc::new(u.tracks(v)?),
            "grid-template-areas" => o.areas = areas(v),
            "grid-template" | "grid" => {
                if name == "grid" {
                    if let Some(i) = v.iter().position(|t| t.is("auto-flow")) {
                        let slash = v.iter().position(|t| *t == Tok::Slash)?;
                        o.by_column = i > slash;
                        o.dense = v.iter().any(|t| t.is("dense"));
                        let auto = |t: &[Tok]| -> Rc<[Track]> { t.iter().filter_map(|t| u.track(t)).collect() };
                        if i < slash {
                            o.auto_rows = auto(&v[i + 1..slash]);
                            o.cols = Rc::new(u.tracks(&v[slash + 1..])?);
                        } else {
                            o.rows = Rc::new(u.tracks(&v[..slash])?);
                            o.auto_cols = auto(&v[i + 1..]);
                        }
                        return Some(());
                    }
                }
                let slash = v.iter().position(|t| *t == Tok::Slash).unwrap_or(v.len());
                let rows = &v[..slash];
                if rows.iter().any(|t| matches!(t, Tok::Str(_))) {
                    o.areas = areas(rows);
                    // Rows without a height are as high as they need to be.
                    let mut list = Vec::new();
                    for (i, t) in rows.iter().enumerate() {
                        if matches!(t, Tok::Str(_)) {
                            let next = rows[i + 1..].iter().find(|t| !matches!(t, Tok::Func(n, _) if &**n == "["));
                            list.push(next.filter(|t| !matches!(t, Tok::Str(_))).and_then(|t| u.track(t)).unwrap_or(Track::Auto));
                        }
                    }
                    let names = vec![Vec::new(); list.len() + 1];
                    o.rows = Rc::new(Tracks { list, names, ..Tracks::default() });
                } else {
                    o.rows = Rc::new(u.tracks(rows)?);
                }
                o.cols = Rc::new(if slash < v.len() { u.tracks(&v[slash + 1..])? } else { Tracks::default() });
            }
            "grid-auto-rows" => o.auto_rows = v.iter().map(|t| u.track(t)).collect::<Option<Vec<_>>>()?.into(),
            "grid-auto-columns" => o.auto_cols = v.iter().map(|t| u.track(t)).collect::<Option<Vec<_>>>()?.into(),
            "grid-auto-flow" => (o.by_column, o.dense) = (v.iter().any(|t| t.is("column")), v.iter().any(|t| t.is("dense"))),
            "grid-row" | "grid-column" | "grid-area" => {
                // Row start, column start, row end, column end.
                let p: Vec<Place> = v.split(|t| *t == Tok::Slash).map(place).collect();
                // A name alone is for the end, too.
                let get = |i: usize, like: usize| {
                    p.get(i).cloned().unwrap_or_else(|| match p.get(like.min(p.len() - 1)) {
                        Some(n @ Place::Name(..)) if name == "grid-area" || i > 0 => n.clone(),
                        _ => Place::Auto,
                    })
                };
                match name {
                    "grid-row" => (o.place[0], o.place[2]) = (get(0, 0), get(1, 0)),
                    "grid-column" => (o.place[1], o.place[3]) = (get(0, 0), get(1, 0)),
                    _ => o.place = [get(0, 0), get(1, 0), get(2, 0), get(3, 1)],
                }
            }
            "grid-row-start" => o.place[0] = place(v),
            "grid-column-start" => o.place[1] = place(v),
            "grid-row-end" => o.place[2] = place(v),
            "grid-column-end" => o.place[3] = place(v),
            // ---- Columns and pages
            "columns" => {
                (o.columns, o.column_width) = (None, None);
                for t in v {
                    match t {
                        Tok::Num(n) => o.columns = Some(n.max(1.0) as u32),
                        t => o.column_width = u.px(t).or(o.column_width),
                    }
                }
            }
            "column-count" => o.columns = if let Tok::Num(n) = first { Some(n.max(1.0) as u32) } else { None },
            "column-width" => o.column_width = u.px(first),
            "column-rule" => o.column_rule = line(v)?,
            "column-rule-width" => o.column_rule.0 = width(first)?,
            "column-rule-style" => o.column_rule.1 = pen(first)?,
            "column-rule-color" => o.column_rule.2 = u.color(first),
            "column-span" => o.span_all = first.is("all"),
            "column-fill" => o.balance = !first.is("auto"),
            "page" => o.page = first.ident().map(|n| if n == "auto" { "" } else { n })?.into(),
            "box-decoration-break" => o.clone_box = first.is("clone"),
            "fill" | "stroke" | "stroke-width" | "stroke-dasharray" | "stroke-linecap" | "stroke-linejoin" | "stroke-opacity" | "fill-opacity" | "fill-rule" => {
                let mut l = o.svg.to_vec();
                l.push((name.into(), v.into()));
                o.svg = l.into();
            }
            _ => return None,
        }
        Some(())
    }
}

fn feature(old: &[([u8; 4], u32)], new: &[([u8; 4], u32)]) -> Rc<[([u8; 4], u32)]> {
    let mut v: Vec<_> = old.iter().filter(|o| new.iter().all(|n| n.0 != o.0)).copied().collect();
    v.extend(new);
    v.into()
}

fn area(n: &str) -> Area {
    match n {
        "padding-box" => Area::Padding,
        "content-box" => Area::Content,
        "text" => Area::Text,
        _ => Area::Border,
    }
}

fn size(t: &[Tok], u: &Units) -> Option<Fit> {
    Some(match t.first()?.ident() {
        Some("cover") => Fit::Cover,
        Some("contain") => Fit::Contain,
        _ => {
            let one = |t: Option<&Tok>| t.filter(|t| !t.is("auto")).and_then(|t| u.len(t));
            Fit::Sides(one(t.first()), one(t.get(1)))
        }
    })
}

fn tiling(t: &[&Tok]) -> (Tiling, Tiling) {
    let one = |t: &Tok| match t.ident() {
        Some("no-repeat") => Tiling::Once,
        Some("space") => Tiling::Space,
        Some("round") => Tiling::Round,
        _ => Tiling::Repeat,
    };
    match t {
        [t] if t.is("repeat-x") => (Tiling::Repeat, Tiling::Once),
        [t] if t.is("repeat-y") => (Tiling::Once, Tiling::Repeat),
        [t] => (one(t), one(t)),
        [a, b, ..] => (one(a), one(b)),
        _ => Default::default(),
    }
}

fn areas(v: &[Tok]) -> Rc<[Vec<Rc<str>>]> {
    v.iter().filter_map(|t| if let Tok::Str(s) = t { Some(s.split_whitespace().map(Rc::from).collect()) } else { None }).collect()
}

fn counters(v: &[Tok], usual: i32) -> Rc<[(Rc<str>, i32)]> {
    let mut out: Vec<(Rc<str>, i32)> = Vec::new();
    for t in v {
        match t {
            Tok::Ident(n) if &**n == "none" => return Rc::new([]),
            Tok::Ident(n) => out.push((n.clone(), usual)),
            Tok::Num(v) => {
                if let Some(l) = out.last_mut() {
                    l.1 = *v as i32;
                }
            }
            _ => {}
        }
    }
    out.into()
}

fn content(t: &Tok, u: &Units, c: &Context) -> Option<Content> {
    Some(match t {
        Tok::Str(s) => Content::Text(s.clone()),
        Tok::Ident(i) => match &**i {
            "open-quote" => Content::Open,
            "close-quote" => Content::Close,
            "no-open-quote" => Content::NoOpen,
            "no-close-quote" => Content::NoClose,
            _ => return None,
        },
        Tok::Func(n, a) => {
            let parts: Vec<&[Tok]> = split(a).collect();
            let name = |i: usize| -> Option<Rc<str>> {
                match parts.get(i)?.first()? {
                    Tok::Ident(s) | Tok::Str(s) | Tok::Url(s) => Some(s.clone()),
                    Tok::Func(f, a) if &**f == "attr" => Some((c.attr)(a.first()?.ident()?).unwrap_or_default().into()),
                    _ => None,
                }
            };
            match &**n {
                "counter" => Content::Counter(name(0)?, None, name(1).unwrap_or("decimal".into())),
                "counters" => Content::Counter(name(0)?, Some(name(1)?), name(2).unwrap_or("decimal".into())),
                "attr" => Content::Text((c.attr)(a.first()?.ident()?).or_else(|| name(1).map(|s| s.to_string())).unwrap_or_default().into()),
                "target-counter" => Content::Target(name(0)?, name(1)?, name(2).unwrap_or("decimal".into())),
                _ => Content::Image(u.image(t)?),
            }
        }
        t => Content::Image(u.image(t)?),
    })
}

fn clip(t: &Tok, u: &Units) -> Option<Clip> {
    let Tok::Func(n, a) = t else { return None };
    let cut = a.iter().position(|t| t.is("at"));
    let center = || (Len::Pct(0.5), Len::Pct(0.5));
    let at = cut.and_then(|i| u.place(&a[i + 1..])).unwrap_or_else(center);
    let head = &a[..cut.unwrap_or(a.len())];
    Some(match &**n {
        "circle" => Clip::Circle(head.first().and_then(|t| u.len(t)), at),
        "ellipse" => Clip::Ellipse(head.first().and_then(|t| u.len(t)).zip(head.get(1).and_then(|t| u.len(t))), at),
        "inset" => {
            let round = a.iter().position(|t| t.is("round"));
            let sides = four(&a[..round.unwrap_or(a.len())].iter().map(|t| u.len(t)).collect::<Option<Vec<_>>>()?)?;
            let r = match round {
                Some(i) => four(&a[i + 1..].iter().map_while(|t| u.len(t)).collect::<Vec<_>>())?,
                None => Default::default(),
            };
            Clip::Inset(sides, Box::new(r.map(|v| (v.clone(), v))))
        }
        "polygon" => Clip::Polygon(split(a).filter_map(|p| if let [x, y] = p { Some((u.len(x)?, u.len(y)?)) } else { None }).collect()),
        _ => return None,
    })
}

/// Puts the values of custom properties in; `None` when one is missing.
fn fill(v: &[Tok], vars: &HashMap<Rc<str>, Rc<[Tok]>>, c: &Context, depth: u32) -> Option<Vec<Tok>> {
    if depth > 16 {
        return None;
    }
    let mut out = Vec::with_capacity(v.len());
    for t in v {
        match t {
            Tok::Func(n, a) if &**n == "var" => {
                let name = a.first()?.ident()?;
                let comma = a.iter().position(|t| *t == Tok::Comma);
                match vars.get(name).and_then(|v| fill(v, vars, c, depth + 1)) {
                    Some(v) => out.extend(v),
                    None => out.extend(fill(&a[comma? + 1..], vars, c, depth + 1)?),
                }
            }
            Tok::Func(n, a) if &**n == "env" => {
                let comma = a.iter().position(|t| *t == Tok::Comma);
                match comma {
                    Some(i) => out.extend(fill(&a[i + 1..], vars, c, depth + 1)?),
                    None => out.push(Tok::Num(0.0)),
                }
            }
            Tok::Func(n, a) => out.push(Tok::Func(n.clone(), fill(a, vars, c, depth + 1)?)),
            t => out.push(t.clone()),
        }
        if out.len() > 100_000 {
            return None;
        }
    }
    Some(out)
}

/// Whether a name is that of a kind of fonts.
pub fn is_generic(n: &str) -> bool {
    GENERIC.contains(&n)
}

#[cfg(test)]
mod tests {
    use super::super::css::declarations;
    use super::*;

    fn style(css: &str) -> Style {
        let d = declarations(css);
        let c = Context { rem: 16.0, vw: 600.0, vh: 800.0, metrics: &|_| (0.5, 0.5), attr: &|n| (n == "title").then(|| "T".to_string()) };
        let parent = Style::root();
        let mut s = parent.child();
        s.apply(&d.iter().collect::<Vec<_>>(), &parent, &c);
        s.settle(false);
        s
    }

    #[test]
    fn properties() {
        let s = style("font: italic bold 20px/1.5 Arial, 'My Font', serif; margin: 1em 10% auto; padding-left: 2rem; border: 2px solid; color: red");
        assert_eq!((s.text.font.size, s.text.font.weight, s.text.font.italic, s.text.font.families.len()), (20.0, 700, true, 3));
        assert_eq!(s.text.line_height, LineHeight::Times(1.5));
        assert_eq!(s.own.margin[0], Size::Len(Len::Px(20.0)));
        assert_eq!((&s.own.margin[1], &s.own.margin[2]), (&Size::Len(Len::Pct(0.1)), &Size::Auto));
        assert_eq!((s.own.border[2], s.border_color(0)), (2.0, [255, 0, 0, 255]));
        assert_eq!(style("border-top: 1px dashed blue").own.border, [1.0, 0.0, 0.0, 0.0]);
        let s = style("--a: 10px; --b: calc(var(--a) * 2); width: var(--b); height: var(--none, 5px); min-width: var(--none)");
        assert_eq!((s.own.width, s.own.height, s.own.min_width), (Size::Len(Len::Px(20.0)), Size::Len(Len::Px(5.0)), Size::Auto));
    }

    #[test]
    fn shorthands() {
        let s = style("background: url(a.png) no-repeat right 10px top / cover, #123; flex: 1; grid-area: 1 / 2 / span 2 / 4");
        assert_eq!(s.own.layers.len(), 2);
        assert_eq!(s.own.layers[0].size, Fit::Cover);
        assert_eq!(s.own.back, [0x11, 0x22, 0x33, 255]);
        assert_eq!((s.own.grow, &s.own.basis), (1.0, &Some(Size::Len(Len::Px(0.0)))));
        assert_eq!(s.own.place, [Place::Line(1), Place::Line(2), Place::Span(2), Place::Line(4)]);
        let s = style("content: 'a' attr(title) counter(x, upper-roman); text-decoration: underline dotted red");
        assert_eq!(s.own.content.unwrap().len(), 3);
        assert_eq!(s.text.rules.len(), 1);
        assert!(knows("display") && knows("grid-template-areas") && !knows("what-ever"));
    }
}
