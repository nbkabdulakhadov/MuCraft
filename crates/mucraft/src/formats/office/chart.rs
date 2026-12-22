//! Charts (DrawingML, ECMA-376 part 1, chapter 21): bars, lines, areas,
//! pies and rings, scatter, bubble and radar charts, from the values that
//! are kept with them.

use super::body::{self, BodyFormat, Context, Defaults};
use super::dom::{is_on, Dom, El};
use super::draw::{draw_line, ellipse, Draw, Fill, Pen};
use super::drawing::{self, Colors};
use super::fonts::Fonts;
use super::numfmt;
use super::package::Rels;
use super::text::{Align, CharStyle, LineStyle, Piece, Shaped};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Bar,
    Line,
    Area,
    Pie,
    Ring,
    Scatter,
    Bubble,
    Radar,
}

#[derive(Clone, Copy, PartialEq)]
enum Stack {
    No,
    Sum,
    Share,
}

struct Series<'a> {
    name: String,
    values: Vec<Option<f64>>,
    /// Positions of scatter charts, and sizes of bubbles.
    xs: Vec<Option<f64>>,
    sizes: Vec<Option<f64>>,
    format: String,
    fill: Option<Fill>,
    pen: Option<Pen>,
    /// Fill and line of single points.
    points: Vec<(usize, Option<Option<Fill>>, Option<Option<Pen>>)>,
    marker: Option<(&'a str, f32)>,
    marker_fill: Option<Fill>,
    labels: Option<El<'a>>,
    smooth: bool,
}

struct Group<'a> {
    kind: Kind,
    stack: Stack,
    /// Bars that lie down.
    flat: bool,
    gap: f32,
    overlap: f32,
    hole: f32,
    turn: f32,
    /// Slices that follow each other against the clock.
    counter: bool,
    /// Prices: lines from the lowest to the highest, and whether there are
    /// bars from the first to the last.
    stock: Option<bool>,
    vary: bool,
    series: Vec<Series<'a>>,
    axes: Vec<&'a str>,
    labels: Option<El<'a>>,
}

struct Setter<'a> {
    c: Context<'a>,
    size: f32,
    /// Size of the chart's title.
    title: f32,
    color: [u8; 3],
    family: &'a str,
    /// Names of groups of names, level by level: the first of each and what
    /// it is called.
    outer: Vec<Vec<(usize, String)>>,
}

impl<'a> Setter<'a> {
    /// The style of some text: the chart's, changed by a `txPr` element.
    fn style(&self, pr: Option<El<'a>>, scale: f32, bold: bool) -> Arc<CharStyle> {
        let r = pr.and_then(|p| p.at(&["p", "pPr", "defRPr"]));
        let size = r.and_then(|r| r.num::<f32>("sz")).map_or(self.size * scale, |s| s / 100.0);
        let bold = r.and_then(|r| r.flag("b")).unwrap_or(bold);
        let italic = r.and_then(|r| r.flag("i")).unwrap_or(false);
        let color = r.and_then(|r| r.child("solidFill")).and_then(|f| drawing::color_in(f, &self.c.colors)).map_or(self.color, |c| c.0);
        let family = r.and_then(|r| r.child("latin")).and_then(|l| l.attr("typeface")).filter(|t| !t.starts_with('+')).unwrap_or(self.family);
        let mut s = CharStyle::plain(self.c.fonts, family, size);
        let face = self.c.fonts.face(family, bold, italic);
        (s.face, s.east, s.complex, s.color) = (face.clone(), face.clone(), face, color);
        Arc::new(s)
    }

    fn line(&self, t: &str, st: &Arc<CharStyle>, width: Option<f32>) -> (Vec<super::text::Line>, f32, f32) {
        let sh = Shaped::new(self.c.fonts, &[Piece::Text(st.clone(), t.to_string())], st, false);
        let ls = LineStyle { align: Align::Center, nowrap: width.is_none(), ..LineStyle::default() };
        let w = width.unwrap_or_else(|| sh.widths().1);
        let l = sh.lines(&ls, &mut |_, _| (0.0, w, 0.0));
        let h = l.iter().map(|l| l.height).sum();
        (l, w, h)
    }

    /// Writes a line of text, `(ax, ay)` of it at the point: 0 left or top,
    /// 0.5 middle, 1 right or bottom. Returns its size.
    #[allow(clippy::too_many_arguments)]
    fn put(&self, out: &mut Vec<Draw>, t: &str, st: &Arc<CharStyle>, x: f32, y: f32, ax: f32, ay: f32) -> (f32, f32) {
        let (l, w, h) = self.line(t, st, None);
        let mut dy = y - h * ay;
        for l in l {
            let k = l.height;
            draw_line(out, l, x - w * ax, dy);
            dy += k;
        }
        (w, h)
    }

    fn measure(&self, t: &str, st: &Arc<CharStyle>) -> (f32, f32) {
        let (_, w, h) = self.line(t, st, None);
        (w, h)
    }
}

/// The strings or numbers of a reference, by their index.
fn points(e: Option<El>) -> (Vec<Option<String>>, String) {
    let Some(e) = e else { return Default::default() };
    let list = e.elements().find_map(|k| match k.name() {
        "numRef" | "strRef" => k.child("numCache").or_else(|| k.child("strCache")),
        "numLit" | "strLit" => Some(k),
        // Several levels of names: the innermost.
        "multiLvlStrRef" => k.child("multiLvlStrCache").and_then(|c| c.child("lvl").or(Some(c))),
        _ => None,
    });
    let Some(l) = list else { return Default::default() };
    let count = l.child("ptCount").or_else(|| e.find("ptCount")).and_then(|p| p.num::<usize>("val")).unwrap_or(0).min(100_000);
    let mut v: Vec<Option<String>> = vec![None; count];
    for p in l.elements().filter(|p| p.name() == "pt") {
        let i = p.num::<usize>("idx").unwrap_or(0);
        if i < 100_000 {
            if i >= v.len() {
                v.resize(i + 1, None);
            }
            v[i] = p.child("v").map(|v| v.text());
        }
    }
    (v, l.child("formatCode").map(|f| f.text()).unwrap_or_default())
}

/// The names above the innermost ones of a reference with several levels.
fn outer(e: Option<El>) -> Vec<Vec<(usize, String)>> {
    let Some(c) = e.and_then(|e| e.at(&["multiLvlStrRef", "multiLvlStrCache"])) else { return Vec::new() };
    let level = |l: El| l.elements().filter(|p| p.name() == "pt").filter_map(|p| Some((p.num::<usize>("idx")?, p.child("v")?.text()))).collect();
    c.elements().filter(|l| l.name() == "lvl").skip(1).take(8).map(level).collect()
}

fn numbers(e: Option<El>) -> (Vec<Option<f64>>, String) {
    let (v, f) = points(e);
    (v.into_iter().map(|s| s.and_then(|s| s.trim().parse::<f64>().ok()).filter(|v| v.is_finite())).collect(), f)
}

fn flag(e: Option<El>) -> bool {
    e.is_some_and(|e| e.attr("val").is_none_or(is_on))
}

/// Steps of 1, 2 or 5 that give about `n` of them.
fn nice_step(range: f64, n: f64) -> f64 {
    let raw = (range / n.max(1.0)).max(1e-300);
    let p = 10f64.powf(raw.log10().floor());
    let k = raw / p;
    p * if k <= 1.0 + 1e-9 { 1.0 } else if k <= 2.0 + 1e-9 { 2.0 } else if k <= 5.0 + 1e-9 { 5.0 } else { 10.0 }
}

/// When a scale starts at zero.
#[derive(Clone, Copy, PartialEq)]
enum Zero {
    Always,
    /// When the values are far apart for their size.
    Far,
    Never,
    /// Always, and it ends where the values do: parts of a whole.
    Share,
}

/// A scale of values along a side of the plot.
struct Scale {
    min: f64,
    max: f64,
    step: f64,
    log: Option<f64>,
    flip: bool,
}

impl Scale {
    /// For values from `lo` to `hi`, in no more than `lines` steps. `zero`
    /// tells whether the scale starts there always, when the values are far
    /// apart, or never.
    fn new(ax: Option<El>, lo: f64, hi: f64, zero: Zero, lines: f32) -> Scale {
        let sc = ax.and_then(|a| a.child("scaling"));
        let given = |n: &str| sc.and_then(|s| s.child(n)).and_then(|m| m.num::<f64>("val"));
        let flip = sc.and_then(|s| s.val("orientation")) == Some("maxMin");
        if let Some(b) = given("logBase").filter(|b| *b > 1.0) {
            let lo = if lo > 0.0 { lo } else { 1.0 };
            let min = given("min").unwrap_or(b.powf(lo.log(b).floor()));
            let max = given("max").unwrap_or(b.powf(hi.max(min * b).log(b).ceil()));
            return Scale { min, max, step: b, log: Some(b), flip };
        }
        let (mut lo, mut hi) = if lo > hi { (0.0, 1.0) } else { (lo, hi) };
        if lo == hi {
            if hi > 0.0 { lo = 0.0 } else if hi < 0.0 { hi = 0.0 } else { hi = 1.0 }
        }
        let always = matches!(zero, Zero::Always | Zero::Share);
        if always || zero == Zero::Far && lo > 0.0 && (hi - lo) > hi / 6.0 {
            lo = lo.min(0.0);
        }
        if always || zero == Zero::Far && hi < 0.0 && (hi - lo) > -lo / 6.0 {
            hi = hi.max(0.0);
        }
        let lines = lines.clamp(1.0, 10.0).floor() as f64;
        let (a, b) = (given("min").unwrap_or(lo), given("max").unwrap_or(hi));
        let own = ax.and_then(|a| a.child("majorUnit")).and_then(|m| m.num::<f64>("val")).filter(|s| *s > 0.0);
        let mut step = own.unwrap_or_else(|| nice_step((b - a).abs().max(1e-12), lines));
        let (mut min, mut max) = (a, b);
        for _ in 0..4 {
            // Some room above the highest value and below the lowest.
            max = given("max").unwrap_or_else(|| {
                let t = (b / step - 1e-9).ceil() * step;
                if b > 0.0 && (t - b) < (b - a) * 0.05 - 1e-12 && zero != Zero::Share { t + step } else if b <= 0.0 { t.min(0.0) } else { t }
            });
            min = given("min").unwrap_or_else(|| {
                let t = (a / step + 1e-9).floor() * step;
                if a != 0.0 && (a - t) < (b - a) * 0.05 - 1e-12 && zero != Zero::Share { t - step } else { t }
            });
            // With that it may be more steps than there is room for.
            if own.is_some() || (max - min) / step <= lines + 1e-6 {
                break;
            }
            step = nice_step(step * 1.5, 1.0);
        }
        Scale { min, max: if max > min { max } else { min + step }, step, log: None, flip }
    }

    /// Where a value is, from 0 to 1.
    fn at(&self, v: f64) -> f32 {
        let t = match self.log {
            Some(b) => (v.max(f64::MIN_POSITIVE).log(b) - self.min.log(b)) / (self.max.log(b) - self.min.log(b)),
            None => (v - self.min) / (self.max - self.min),
        };
        let t = t.clamp(-0.5, 1.5) as f32;
        if self.flip { 1.0 - t } else { t }
    }

    fn ticks(&self) -> Vec<f64> {
        let mut v = Vec::new();
        match self.log {
            Some(b) => {
                let mut x = self.min;
                while x <= self.max * (1.0 + 1e-9) && v.len() < 100 {
                    v.push(x);
                    x *= b;
                }
            }
            None => {
                let n = ((self.max - self.min) / self.step + 1e-6).floor() as usize;
                for i in 0..=n.min(500) {
                    let x = self.min + i as f64 * self.step;
                    v.push(if x.abs() < self.step * 1e-9 { 0.0 } else { x });
                }
            }
        }
        v
    }
}

fn polyline(pts: &[(f32, f32)], smooth: bool, close: bool) -> Path {
    let mut p = Path::new();
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i == 0 {
            p.move_to(x, y);
        } else if smooth {
            // Through the points, with the direction of their neighbours.
            let at = |k: isize| pts[k.clamp(0, pts.len() as isize - 1) as usize];
            let i = i as isize;
            let (a, b, c, d) = (at(i - 2), at(i - 1), at(i), at(i + 1));
            p.curve_to(b.0 + (c.0 - a.0) / 6.0, b.1 + (c.1 - a.1) / 6.0, c.0 - (d.0 - b.0) / 6.0, c.1 - (d.1 - b.1) / 6.0, x, y);
        } else {
            p.line_to(x, y);
        }
    }
    if close {
        p.close();
    }
    p
}

fn path(p: Path, fill: Option<Fill>, pen: Option<Pen>) -> Draw {
    Draw::Path { path: Arc::new(p), even_odd: false, fill, pen, m: Matrix::IDENTITY }
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Path {
    let mut p = Path::new();
    p.rect(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
    p
}

fn mark(out: &mut Vec<Draw>, kind: &str, x: f32, y: f32, size: f32, fill: &Option<Fill>, pen: &Option<Pen>) {
    let r = size / 2.0;
    let mut p = Path::new();
    match kind {
        "none" => return,
        "circle" | "dot" => ellipse(&mut p, x, y, r, r),
        "diamond" => p = polyline(&[(x, y - r), (x + r, y), (x, y + r), (x - r, y)], false, true),
        "triangle" => p = polyline(&[(x, y - r), (x + r, y + r), (x - r, y + r)], false, true),
        "x" | "star" | "plus" => {
            let mut lines = vec![];
            if kind != "plus" {
                lines.extend([((x - r, y - r), (x + r, y + r)), ((x - r, y + r), (x + r, y - r))]);
            }
            if kind != "x" {
                lines.extend([((x, y - r), (x, y + r)), ((x - r, y), (x + r, y))]);
            }
            for (a, b) in lines {
                p.move_to(a.0, a.1);
                p.line_to(b.0, b.1);
            }
            let color = match fill {
                Some(Fill::Solid(c, _)) => *c,
                _ => [0; 3],
            };
            out.push(path(p, None, Some(pen.clone().unwrap_or(Pen::new(color, 0.75)))));
            return;
        }
        "dash" => p = rect(x - r, y - r * 0.3, x + r, y + r * 0.3),
        _ => p = rect(x - r, y - r, x + r, y + r),
    }
    out.push(path(p, fill.clone(), pen.clone()));
}

/// The place that a `layout` gives, in a chart of the given size: its corner,
/// and its width and height when it has them.
fn placed(e: Option<El>, (w, h): (f32, f32)) -> Option<(f32, f32, Option<f32>, Option<f32>)> {
    let m = e?.at(&["layout", "manualLayout"])?;
    let v = |n: &str| m.child(n).and_then(|v| v.num::<f32>("val")).filter(|v| v.is_finite());
    // Other modes are distances from where it would be.
    if m.val("xMode") != Some("edge") || m.val("yMode") != Some("edge") {
        return None;
    }
    let side = |n: &str, at: f32| v(n).map(|s| if m.val(&format!("{n}Mode")) == Some("edge") { s - at } else { s }).filter(|s| *s > 0.0);
    let (x, y) = (v("x")?, v("y")?);
    Some((x * w, y * h, side("w", x).map(|s| s * w), side("h", y).map(|s| s * h)))
}

/// Draws a chart in a box of the given size.
fn number_text(fonts: &Fonts, code: &str, v: f64) -> String {
    numfmt::format_in(code, v, false, fonts.place).text
}

pub fn draw(d: &Dom, (w, h): (f32, f32), colors: &Colors, fonts: &Fonts, rels: &Rels) -> Vec<Draw> {
    let root = d.root();
    let Some(chart) = root.child("chart") else { return Vec::new() };
    let Some(plot) = chart.child("plotArea") else { return Vec::new() };
    let c = Context { fonts, colors: *colors, rels, slide: 0 };
    let tx = root.child("txPr");
    let def = tx.and_then(|t| t.at(&["p", "pPr", "defRPr"]));
    let mut set = Setter {
        outer: Vec::new(),
        c,
        size: def.and_then(|r| r.num::<f32>("sz")).map_or(10.0, |s| s / 100.0),
        title: def.and_then(|r| r.num::<f32>("sz")).map_or(18.0, |s| s / 100.0 * 1.2),
        color: def.and_then(|r| r.child("solidFill")).and_then(|f| drawing::color_in(f, colors)).map(|c| c.0).or_else(|| colors.scheme("tx1")).unwrap_or([0; 3]),
        family: def.and_then(|r| r.child("latin")).and_then(|l| l.attr("typeface")).filter(|t| !t.starts_with('+')).or_else(|| colors.theme.font(false, "latin")).unwrap_or("Calibri"),
    };
    // Built-in looks: gray, in all accents, or in shades of one.
    let look = root.content().iter().find(|e| e.name() == "style").and_then(|s| s.num::<usize>("val")).map_or(2, |v| v % 100);
    let look = (look + 7) % 8;
    let mut out = Vec::new();
    if let Some(sp) = root.child("spPr") {
        let fill = drawing::fill_in(sp, colors, rels).flatten();
        let pen = sp.child("ln").and_then(|l| drawing::line(l, colors, None)).flatten();
        if fill.is_some() || pen.is_some() {
            out.push(path(rect(0.0, 0.0, w, h), fill, pen));
        }
    }

    // What there is to draw.
    let mut groups: Vec<Group> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut count = 0usize;
    for g in plot.elements() {
        let kind = match g.name() {
            "barChart" | "bar3DChart" => Kind::Bar,
            "lineChart" | "line3DChart" | "stockChart" => Kind::Line,
            "areaChart" | "area3DChart" | "surfaceChart" | "surface3DChart" => Kind::Area,
            "pieChart" | "pie3DChart" | "ofPieChart" => Kind::Pie,
            "doughnutChart" => Kind::Ring,
            "scatterChart" => Kind::Scatter,
            "bubbleChart" => Kind::Bubble,
            "radarChart" => Kind::Radar,
            _ => continue,
        };
        let num = |n: &str, d: f32| g.child(n).and_then(|e| e.num::<f32>("val")).unwrap_or(d);
        let stack = match g.val("grouping") {
            Some("stacked") => Stack::Sum,
            Some("percentStacked") => Stack::Share,
            _ => Stack::No,
        };
        let lines_only = g.val("scatterStyle").is_some_and(|s| s == "lineMarker" || s.starts_with("smooth"));
        let mut series = Vec::new();
        for s in g.elements().filter(|s| s.name() == "ser") {
            let idx = s.child("idx").and_then(|i| i.num::<usize>("val")).unwrap_or(count);
            count += 1;
            let auto = series_color(look, idx, colors);
            let sp = s.child("spPr");
            let own_fill = sp.and_then(|p| drawing::fill_in(p, colors, rels));
            let own_pen = sp.and_then(|p| p.child("ln")).and_then(|l| drawing::line(l, colors, None));
            let stroked = matches!(kind, Kind::Line | Kind::Scatter | Kind::Radar);
            let (values, format) = numbers(s.child("val").or_else(|| s.child("yVal")));
            let (cats, cat_format) = points(s.child("cat"));
            if cats.len() > names.len() {
                set.outer = outer(s.child("cat"));
                let date = numfmt::is_date(&cat_format);
                names = cats
                    .into_iter()
                    .map(|c| {
                        let c = c.unwrap_or_default();
                        match c.parse::<f64>() {
                            Ok(v) if date || !cat_format.is_empty() => number_text(set.c.fonts, &cat_format, v),
                            _ => c,
                        }
                    })
                    .collect();
            }
            let width = if kind == Kind::Scatter { 1.5 } else { 2.25 };
            let marker = s.child("marker");
            let default_mark = ["diamond", "square", "triangle", "x", "star", "circle", "plus", "dot", "dash"][idx % 9];
            let shows_marks = match kind {
                Kind::Line => flag(g.child("marker")) || marker.is_some(),
                Kind::Scatter => true,
                Kind::Radar => g.val("radarStyle") == Some("marker"),
                _ => false,
            };
            let symbol = marker.and_then(|m| m.val("symbol")).filter(|s| *s != "auto").unwrap_or(default_mark);
            let msize = marker.and_then(|m| m.child("size")).and_then(|m| m.num::<f32>("val")).unwrap_or(if kind == Kind::Scatter { 7.0 } else { 5.0 });
            series.push(Series {
                name: s.child("tx").map(|t| points(Some(t)).0.into_iter().flatten().next().or_else(|| t.child("v").map(|v| v.text())).unwrap_or_default()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Series{}", count)),
                xs: numbers(s.child("xVal")).0,
                sizes: numbers(s.child("bubbleSize")).0,
                values,
                format,
                fill: match own_fill {
                    Some(f) => f,
                    None => Some(Fill::Solid(auto, 1.0)),
                },
                pen: match (own_pen, stroked) {
                    (Some(p), _) => p,
                    (None, true) if kind != Kind::Scatter || lines_only || sp.is_none() && g.val("scatterStyle").is_none() => Some(Pen { round: true, ..Pen::new(auto, width) }),
                    _ => None,
                },
                points: s
                    .elements()
                    .filter(|p| p.name() == "dPt")
                    .filter_map(|p| {
                        let sp = p.child("spPr")?;
                        Some((p.child("idx")?.num("val")?, drawing::fill_in(sp, colors, rels), sp.child("ln").and_then(|l| drawing::line(l, colors, None))))
                    })
                    .collect(),
                marker: shows_marks.then_some((symbol, msize)),
                marker_fill: marker.and_then(|m| m.child("spPr")).and_then(|p| drawing::fill_in(p, colors, rels)).unwrap_or(Some(Fill::Solid(auto, 1.0))),
                labels: s.child("dLbls"),
                smooth: flag(s.child("smooth")),
            });
        }
        groups.push(Group {
            kind,
            stack,
            flat: g.val("barDir") == Some("bar"),
            gap: num("gapWidth", 150.0) / 100.0,
            overlap: num("overlap", if stack == Stack::No { 0.0 } else { 100.0 }) / 100.0,
            hole: num("holeSize", 50.0) / 100.0,
            turn: num("firstSliceAng", 0.0),
            counter: flag(g.child("counter")),
            stock: (g.name() == "stockChart").then(|| g.child("upDownBars").is_some()),
            vary: g.child("varyColors").map_or(matches!(kind, Kind::Pie | Kind::Ring), |v| flag(Some(v))),
            series,
            axes: g.elements().filter(|a| a.name() == "axId").filter_map(|a| a.attr("val")).collect(),
            labels: g.child("dLbls"),
        });
    }
    let n_series: usize = groups.iter().map(|g| g.series.len()).sum();
    let round = groups.iter().any(|g| matches!(g.kind, Kind::Pie | Kind::Ring));
    let pad = (w.min(h) * 0.02).clamp(2.0, 8.0);
    let mut area = Rect::new(pad, pad, w - pad, h - pad);

    // Title.
    let title = chart.child("title");
    if !flag(chart.child("autoTitleDeleted")) || title.is_some() {
        let single = || groups.iter().flat_map(|g| &g.series).next().filter(|_| n_series == 1).map(|s| s.name.clone());
        let over = title.is_some_and(|t| flag(t.child("overlay")));
        let rich = title.and_then(|t| t.at(&["tx", "rich"]));
        let st = set.style(title.and_then(|t| t.child("txPr")), set.title / set.size, true);
        let mut th = 0.0;
        if let Some(r) = rich {
            let mut d = Defaults::new(colors);
            (d.size, d.bold, d.align, d.color) = (set.title, true, Align::Center, (set.color, 1.0));
            let f = BodyFormat::new(&[]);
            let b = body::set(&c, r, &[], d, area.width(), &f);
            th = b.h;
            // Its lines are centred in all the width.
            let (x, y) = placed(title, (w, h)).map_or((area.x0, area.y0 + pad), |p| (p.0 - (area.width() - b.w), p.1));
            out.extend(b.draws(x, y));
        } else if title.is_some() || single().is_some() && groups.len() == 1 && title.is_none() && chart.child("autoTitleDeleted").is_some() {
            let t = title.and_then(|t| t.child("tx")).and_then(|t| points(Some(t)).0.into_iter().flatten().next()).or_else(single);
            if let Some(t) = t {
                let (x, y, k) = placed(title, (w, h)).map_or((w / 2.0, area.y0 + pad, 0.5), |p| (p.0, p.1, 0.0));
                th = set.put(&mut out, &t, &st, x, y, k, 0.0).1;
            }
        }
        if th > 0.0 && !over {
            area.y0 += th + pad * 2.0;
        }
    }

    // Other texts at places of their own.
    for n in chart.elements().filter(|n| n.name() == "note") {
        let (Some(p), Some(r)) = (placed(Some(n), (w, h)), n.child("rich")) else { continue };
        let mut d = Defaults::new(colors);
        (d.size, d.align, d.color) = (set.size, Align::Center, (set.color, 1.0));
        let b = body::set(&c, r, &[], d, w, &BodyFormat::new(&[]));
        // Its lines are centred in all the width.
        let x = p.0 - (w - b.w);
        out.extend(b.draws(x, p.1));
    }

    // Legend, which goes over the plot.
    let mut over_all: Vec<Draw> = Vec::new();
    if let Some(l) = chart.child("legend") {
        let st = set.style(l.child("txPr"), 1.0, false);
        let gone: Vec<usize> = l.elements().filter(|e| e.name() == "legendEntry" && flag(e.child("delete"))).filter_map(|e| e.child("idx")?.num("val")).collect();
        let mut entries: Vec<(String, Option<Fill>, Option<Pen>, Option<(&str, f32, Option<Fill>)>)> = Vec::new();
        for g in &groups {
            if matches!(g.kind, Kind::Pie | Kind::Ring) && g.vary {
                if let Some(s) = g.series.first() {
                    for i in 0..s.values.len() {
                        let name = names.get(i).cloned().filter(|n| !n.is_empty()).unwrap_or_else(|| (i + 1).to_string());
                        entries.push((name, point_fill(s, i, true, look, colors), None, None));
                    }
                }
                continue;
            }
            let from = entries.len();
            for s in &g.series {
                let line = matches!(g.kind, Kind::Line | Kind::Scatter | Kind::Radar);
                entries.push((s.name.clone(), if line { None } else { s.fill.clone() }, s.pen.clone(), s.marker.filter(|_| line).map(|m| (m.0, m.1, s.marker_fill.clone()))));
            }
            // One below the other as the parts of the bars are.
            if g.stack != Stack::No && g.kind == Kind::Bar && !g.flat && !matches!(l.val("legendPos"), Some("t" | "b")) {
                entries[from..].reverse();
            }
        }
        let entries: Vec<_> = entries.into_iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|e| e.1).collect();
        let sizes: Vec<(f32, f32)> = entries.iter().map(|e| set.measure(&e.0, &st)).collect();
        let em = st.size;
        let key = if entries.iter().any(|e| e.1.is_none()) { em * 2.4 } else { em * 0.6 };
        let row = sizes.first().map_or(em, |s| s.1);
        let over = flag(l.child("overlay"));
        let one = |out: &mut Vec<Draw>, i: usize, x: f32, y: f32| {
            let (name, fill, pen, marker) = &entries[i];
            let mid = y + row / 2.0;
            if fill.is_some() {
                let k = em * 0.6;
                out.push(path(rect(x + (key - k) / 2.0, mid - k / 2.0, x + (key + k) / 2.0, mid + k / 2.0), fill.clone(), pen.clone()));
            } else if pen.is_some() || marker.is_some() {
                if pen.is_some() {
                    out.push(path(polyline(&[(x, mid), (x + key, mid)], false, false), None, pen.clone()));
                }
                if let Some((k, s, f)) = marker {
                    mark(out, k, x + key / 2.0, mid, *s, f, &None);
                }
            }
            set.put(out, name, &st, x + key + em * 0.4, y, 0.0, 0.0);
        };
        let pos = l.val("legendPos").unwrap_or("r");
        let own = placed(Some(l), (w, h));
        let frame = l.child("spPr").map(|sp| (drawing::fill_in(sp, colors, rels).flatten(), sp.child("ln").and_then(|l| drawing::line(l, colors, None)).flatten())).filter(|f| f.0.is_some() || f.1.is_some());
        if !entries.is_empty() {
            if matches!(pos, "t" | "b") {
                // In rows, each centred.
                let gap = em * 1.2;
                let mut rows: Vec<(Vec<usize>, f32)> = vec![(Vec::new(), 0.0)];
                for (i, s) in sizes.iter().enumerate() {
                    let wide = key + em * 0.4 + s.0 + gap;
                    let r = rows.last_mut().unwrap();
                    if !r.0.is_empty() && r.1 + wide - gap > area.width() {
                        rows.push((vec![i], wide));
                    } else {
                        r.0.push(i);
                        r.1 += wide;
                    }
                }
                let total = rows.len() as f32 * row * 1.1;
                let mut y = if pos == "t" { area.y0 } else { area.y1 - total };
                let widest = rows.iter().map(|r| r.1 - gap).fold(0.0, f32::max);
                if let Some(p) = own {
                    y = p.1;
                }
                for (ids, width) in rows {
                    let mut x = match own {
                        Some(p) => p.0 + (widest - (width - gap)) / 2.0,
                        None => (area.x0 + area.x1 - (width - gap)) / 2.0,
                    };
                    if let (Some(p), true) = (&frame, over_all.is_empty()) {
                        let x0 = own.map_or((area.x0 + area.x1 - widest) / 2.0, |p| p.0);
                        over_all.push(path(rect(x0 - em * 0.4, y - em * 0.3, x0 + widest + em * 0.4, y + total + em * 0.2), p.0.clone(), p.1.clone()));
                    }
                    for i in ids {
                        one(&mut over_all, i, x, y);
                        x += key + em * 0.4 + sizes[i].0 + gap;
                    }
                    y += row * 1.1;
                }
                if !over {
                    if pos == "t" { area.y0 += total + pad } else { area.y1 -= total + pad }
                }
            } else {
                let width = sizes.iter().map(|s| s.0).fold(0.0, f32::max) + key + em * 0.4;
                let step = (row * 1.25).min((area.height() / entries.len() as f32).max(row * 0.9));
                let total = step * entries.len() as f32;
                let x = if pos == "l" { area.x0 } else { area.x1 - width };
                let top = if pos == "tr" { area.y0 } else { (area.y0 + area.y1 - total) / 2.0 };
                let (x, top) = own.map_or((x, top), |p| (p.0, p.1));
                if let Some(p) = &frame {
                    over_all.push(path(rect(x - em * 0.4, top - em * 0.3, x + width + em * 0.4, top + total + em * 0.2), p.0.clone(), p.1.clone()));
                }
                for i in 0..entries.len() {
                    one(&mut over_all, i, x, top + i as f32 * step);
                }
                if !over {
                    if pos == "l" { area.x0 += width + pad } else { area.x1 -= width + pad }
                }
            }
        }
    }

    // A plot with a place of its own.
    let fixed = placed(Some(plot), (w, h)).and_then(|p| Some(Rect::new(p.0, p.1, p.0 + p.2?, p.1 + p.3?)));
    let inner = plot.at(&["layout", "manualLayout"]).and_then(|m| m.val("layoutTarget")) == Some("inner");
    if let Some(f) = fixed {
        area = f;
    }

    if round {
        for g in &groups {
            pie(&set, g, &names, area, look, colors, &mut out);
        }
        out.append(&mut over_all);
        return out;
    }
    if groups.iter().any(|g| g.kind == Kind::Radar) {
        for g in &groups {
            radar(&set, g, &names, area, plot, &mut out);
        }
        out.append(&mut over_all);
        return out;
    }
    plane(&set, &groups, &names, (area, (w, h)), fixed.filter(|_| inner), plot, look, colors, &mut out);
    out.append(&mut over_all);
    out
}

/// The colour of a series that has none of its own.
fn series_color(look: usize, i: usize, c: &Colors) -> [u8; 3] {
    if look != 1 {
        // Shades of gray or of one accent.
        let base = if look == 0 { [89; 3] } else { c.scheme(["accent1", "accent2", "accent3", "accent4", "accent5", "accent6"][look - 2]).unwrap_or([68, 114, 196]) };
        return drawing::lighter(base, [0.0, 0.45, 0.2, 0.65, -0.3][i % 5]);
    }
    let base = c.scheme(["accent1", "accent2", "accent3", "accent4", "accent5", "accent6"][i % 6]).unwrap_or([68, 114, 196]);
    // Later rounds are darker, then lighter.
    match i / 6 % 4 {
        0 => base,
        1 => base.map(|v| (v as f32 * 0.6) as u8),
        2 => base.map(|v| (v as f32 + (255.0 - v as f32) * 0.4) as u8),
        _ => base.map(|v| (v as f32 * 0.8) as u8),
    }
}

fn point_fill(s: &Series, i: usize, vary: bool, look: usize, c: &Colors) -> Option<Fill> {
    match s.points.iter().find(|p| p.0 == i) {
        Some((_, Some(f), _)) => f.clone(),
        _ if vary => Some(Fill::Solid(series_color(look, i, c), 1.0)),
        _ => s.fill.clone(),
    }
}

fn point_pen(s: &Series, i: usize) -> Option<Pen> {
    match s.points.iter().find(|p| p.0 == i) {
        Some((_, _, Some(p))) => p.clone(),
        _ => s.pen.clone(),
    }
}

/// The text of a point's label, if it has one.
fn label(fonts: &Fonts, g: &Group, s: &Series, i: usize, name: &str, share: f64) -> Option<String> {
    let l = s.labels.or(g.labels)?;
    let own = l.elements().find(|d| d.name() == "dLbl" && d.child("idx").and_then(|x| x.num::<usize>("val")) == Some(i));
    if own.is_some_and(|o| flag(o.child("delete"))) || flag(l.child("delete")) {
        return None;
    }
    if let Some(r) = own.and_then(|o| o.at(&["tx", "rich"])) {
        return Some(r.text());
    }
    let shows = |n: &str| flag(own.and_then(|o| o.child(n)).or_else(|| l.child(n)));
    let code = own.and_then(|o| o.child("numFmt")).or_else(|| l.child("numFmt")).filter(|f| f.flag("sourceLinked") != Some(true)).and_then(|f| f.attr_text("formatCode")).map(|f| f.into_owned());
    let mut parts = Vec::new();
    if shows("showSerName") {
        parts.push(s.name.clone());
    }
    if shows("showCatName") {
        parts.push(name.to_string());
    }
    if shows("showVal") {
        if let Some(v) = s.values.get(i).copied().flatten() {
            parts.push(number_text(fonts, code.as_deref().unwrap_or(&s.format), v));
        }
    }
    if shows("showPercent") {
        parts.push(number_text(fonts, code.as_deref().filter(|c| c.contains('%')).unwrap_or("0%"), share));
    }
    let sep = l.child("separator").map(|s| s.text()).unwrap_or_else(|| "; ".into());
    (!parts.is_empty()).then(|| parts.join(&sep))
}

fn pie(set: &Setter, g: &Group, names: &[String], area: Rect, look: usize, colors: &Colors, out: &mut Vec<Draw>) {
    let (cx, cy) = ((area.x0 + area.x1) / 2.0, (area.y0 + area.y1) / 2.0);
    let outside = g.series.iter().any(|s| s.labels.or(g.labels).is_some_and(|l| matches!(l.val("dLblPos"), Some("outEnd" | "bestFit"))));
    let r = (area.width().min(area.height()) / 2.0 * if outside { 0.8 } else { 0.96 }).max(1.0);
    let ring = g.kind == Kind::Ring;
    let n = if ring { g.series.len().max(1) } else { 1 };
    for (k, s) in g.series.iter().enumerate().take(n) {
        let (r0, r1) = if ring {
            let band = r * (1.0 - g.hole) / n as f32;
            (r * g.hole + band * k as f32, r * g.hole + band * (k + 1) as f32)
        } else {
            (0.0, r)
        };
        let total: f64 = s.values.iter().flatten().map(|v| v.abs()).sum();
        if total <= 0.0 {
            continue;
        }
        let mut a = (g.turn - 90.0).to_radians();
        let mut texts = Vec::new();
        for (i, v) in s.values.iter().enumerate() {
            let share = v.unwrap_or(0.0).abs() / total;
            let sweep = share as f32 * std::f32::consts::TAU * if g.counter { -1.0 } else { 1.0 };
            if sweep == 0.0 {
                continue;
            }
            let mut p = Path::new();
            arc(&mut p, cx, cy, r1, a, sweep, true);
            if r0 > 0.0 {
                arc(&mut p, cx, cy, r0, a + sweep, -sweep, false);
            } else if share < 0.999_999 {
                p.line_to(cx, cy);
            }
            p.close();
            out.push(path(p, point_fill(s, i, g.vary, look, colors), point_pen(s, i)));
            if let Some(t) = label(set.c.fonts, g, s, i, names.get(i).map_or("", |n| n.as_str()), share) {
                let mid = a + sweep / 2.0;
                let at = s.labels.or(g.labels).and_then(|l| l.val("dLblPos"));
                let far = if ring { (r0 + r1) / 2.0 } else { match at {
                    Some("outEnd") => r * 1.14,
                    Some("ctr") => r * 0.5,
                    Some("inEnd") => r * 0.82,
                    _ => r * 0.68,
                } };
                texts.push((t, cx + far * mid.cos(), cy + far * mid.sin()));
            }
            a += sweep;
        }
        let st = set.style(s.labels.or(g.labels).and_then(|l| l.child("txPr")), 1.0, false);
        for (t, x, y) in texts {
            set.put(out, &t, &st, x, y, 0.5, 0.5);
        }
    }
}

fn arc(p: &mut Path, cx: f32, cy: f32, r: f32, from: f32, sweep: f32, start: bool) {
    let n = (sweep.abs() / 0.8).ceil().max(1.0) as usize;
    let d = sweep / n as f32;
    let k = 4.0 / 3.0 * (d / 4.0).tan() * r;
    let (s, c) = from.sin_cos();
    if start { p.move_to(cx + r * c, cy + r * s) } else { p.line_to(cx + r * c, cy + r * s) }
    for i in 0..n {
        let (s0, c0) = (from + d * i as f32).sin_cos();
        let (s1, c1) = (from + d * (i + 1) as f32).sin_cos();
        p.curve_to(cx + r * c0 - k * s0, cy + r * s0 + k * c0, cx + r * c1 + k * s1, cy + r * s1 - k * c1, cx + r * c1, cy + r * s1);
    }
}

/// The range of some values.
fn range<'v>(it: impl Iterator<Item = &'v f64>) -> (f64, f64) {
    it.fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)))
}

fn radar(set: &Setter, g: &Group, names: &[String], area: Rect, plot: El, out: &mut Vec<Draw>) {
    let n = g.series.iter().map(|s| s.values.len()).max().unwrap_or(0).max(names.len());
    if n < 3 {
        return;
    }
    let st = set.style(None, 1.0, false);
    let r = (area.width().min(area.height()) / 2.0 - st.size * 1.8).max(5.0);
    let (cx, cy) = ((area.x0 + area.x1) / 2.0, (area.y0 + area.y1) / 2.0);
    let (lo, hi) = range(g.series.iter().flat_map(|s| s.values.iter().flatten()));
    let scale = Scale::new(plot.child("valAx"), lo, hi, Zero::Always, r / (st.size * 1.15));
    let at = |i: usize, t: f32| {
        let a = (i as f32 / n as f32 * 360.0 - 90.0).to_radians();
        (cx + a.cos() * r * t, cy + a.sin() * r * t)
    };
    let grid = Pen::new([190; 3], 0.5);
    for v in scale.ticks() {
        let pts: Vec<_> = (0..n).map(|i| at(i, scale.at(v))).collect();
        out.push(path(polyline(&pts, false, true), None, Some(grid.clone())));
    }
    for i in 0..n {
        out.push(path(polyline(&[(cx, cy), at(i, 1.0)], false, false), None, Some(grid.clone())));
        let (x, y) = at(i, 1.0 + st.size * 0.9 / r);
        set.put(out, names.get(i).map_or("", |n| n.as_str()), &st, x, y, if (x - cx).abs() < 2.0 { 0.5 } else if x < cx { 1.0 } else { 0.0 }, 0.5);
    }
    for v in scale.ticks() {
        let (x, y) = at(0, scale.at(v));
        set.put(out, &numfmt::general(v), &st, x - 3.0, y, 1.0, 0.5);
    }
    for s in &g.series {
        let pts: Vec<_> = s.values.iter().enumerate().filter_map(|(i, v)| v.map(|v| at(i, scale.at(v)))).collect();
        out.push(path(polyline(&pts, false, true), None, s.pen.clone()));
        if let Some((k, size)) = s.marker {
            pts.iter().for_each(|p| mark(out, k, p.0, p.1, size, &s.marker_fill, &None));
        }
    }
}

/// Charts between two axes.
#[allow(clippy::too_many_arguments)]
fn plane(set: &Setter, groups: &[Group], names: &[String], (area, whole): (Rect, (f32, f32)), fixed: Option<Rect>, plot: El, look: usize, colors: &Colors, out: &mut Vec<Draw>) {
    let axes: Vec<El> = plot.elements().filter(|a| matches!(a.name(), "catAx" | "valAx" | "dateAx" | "serAx")).collect();
    let find = |id: &str| axes.iter().find(|a| a.val("axId") == Some(id)).copied();
    let Some(first) = groups.first() else { return };
    let flat = first.flat;
    let xy = groups.iter().any(|g| matches!(g.kind, Kind::Scatter | Kind::Bubble));
    let n = groups.iter().flat_map(|g| &g.series).map(|s| s.values.len()).max().unwrap_or(0).max(names.len()).max(1);
    // The axis of names (or of x values) and that of values, per group.
    let pick = |g: &Group| -> (Option<El>, Option<El>) {
        let a: Vec<El> = g.axes.iter().filter_map(|i| find(i)).collect();
        if xy {
            let across = a.iter().find(|a| matches!(a.val("axPos"), Some("b" | "t"))).or(a.first()).copied();
            (across, a.iter().find(|x| Some(x.key()) != across.map(|c| c.key())).copied())
        } else {
            (a.iter().find(|a| a.name() != "valAx").copied(), a.iter().find(|a| a.name() == "valAx").copied())
        }
    };
    let main = pick(first);
    let shown = |a: Option<El>| a.is_some_and(|a| !flag(a.child("delete")));
    let cat_st = set.style(main.0.and_then(|a| a.child("txPr")), 1.0, false);
    let val_st = set.style(main.1.and_then(|a| a.child("txPr")), 1.0, false);

    // Sums of stacked values, for the scales.
    let extent = |g: &Group| -> (f64, f64) {
        match g.stack {
            Stack::Share => (if g.series.iter().flat_map(|s| s.values.iter().flatten()).any(|v| *v < 0.0) { -1.0 } else { 0.0 }, 1.0),
            Stack::Sum => {
                let (mut lo, mut hi) = (0f64, 0f64);
                for i in 0..n {
                    let v: Vec<f64> = g.series.iter().filter_map(|s| s.values.get(i).copied().flatten()).collect();
                    lo = lo.min(v.iter().filter(|v| **v < 0.0).sum());
                    hi = hi.max(v.iter().filter(|v| **v > 0.0).sum());
                }
                (lo, hi)
            }
            Stack::No => range(g.series.iter().flat_map(|s| s.values.iter().flatten())),
        }
    };
    let format_of = |a: Option<El>, g: &Group| -> String {
        let f = a.and_then(|a| a.child("numFmt"));
        let linked = f.is_none_or(|f| f.flag("sourceLinked") == Some(true));
        let own = f.and_then(|f| f.attr_text("formatCode")).map(|f| f.into_owned()).unwrap_or_default();
        if g.stack == Stack::Share && linked {
            "0%".into()
        } else if linked {
            g.series.first().map(|s| s.format.clone()).filter(|f| !f.is_empty()).unwrap_or(own)
        } else {
            own
        }
    };
    // Groups on a second axis of values have a scale of their own.
    let second = groups.iter().position(|g| pick(g).1.map(|a| a.key()) != main.1.map(|a| a.key()));
    let scale_of = |which: &dyn Fn(usize) -> bool, ax: Option<El>, room: f32, limit: Option<f32>| {
        let gs: Vec<&Group> = groups.iter().enumerate().filter(|(i, _)| which(*i)).map(|g| g.1).collect();
        let (lo, hi) = gs.iter().map(|g| extent(g)).fold((f64::MAX, f64::MIN), |a, b| (a.0.min(b.0), a.1.max(b.1)));
        let zero = if gs.iter().all(|g| g.stack == Stack::Share) {
            Zero::Share
        } else if gs.iter().any(|g| matches!(g.kind, Kind::Bar | Kind::Area) && g.stack == Stack::Sum) {
            Zero::Always
        } else {
            Zero::Far
        };
        // As many as there is room for their labels.
        let one = if flat {
            let f = format_of(ax, gs.first().copied().unwrap_or(first));
            set.measure(&number_text(set.c.fonts, &f, hi.max(1.0).min(1e15).round()), &val_st).0.max(val_st.size)
        } else {
            val_st.size * 1.15
        };
        Scale::new(ax, lo, hi, zero, limit.unwrap_or(room / one))
    };
    let on_second = |i: usize| second.is_some_and(|s| i >= s && pick(&groups[i]).1.map(|a| a.key()) != main.1.map(|a| a.key()));
    let room = match fixed {
        Some(f) => if flat { f.width() } else { f.height() },
        None => 0.85 * if flat { area.width() } else { area.height() },
    };
    let vs = scale_of(&|i| !on_second(i), main.1, room, None);
    let ax2 = second.and_then(|s| pick(&groups[s]).1);
    // With about as many steps as the first one has.
    let vs2 = second.map(|_| scale_of(&on_second, ax2, room, Some(vs.ticks().len() as f32 - 1.0)));
    let xs = xy.then(|| {
        let all: Vec<f64> = groups.iter().flat_map(|g| &g.series).flat_map(|s| if s.xs.iter().any(|x| x.is_some()) { s.xs.iter().flatten().copied().collect::<Vec<_>>() } else { (1..=s.values.len()).map(|i| i as f64).collect() }).collect();
        let (lo, hi) = range(all.iter());
        let f = main.0.and_then(|a| a.child("numFmt")).and_then(|f| f.attr_text("formatCode")).map(|f| f.into_owned()).unwrap_or_default();
        let one = set.measure(&number_text(set.c.fonts, &f, if hi.abs() >= 10.0 { hi.round() } else { 0.5 }), &cat_st).0.max(cat_st.size) * 1.1;
        Scale::new(main.0, lo, hi, Zero::Never, fixed.map_or(area.width() * 0.85, |f| f.width()) / one)
    });
    let vf = format_of(main.1, first);
    let value_labels: Vec<(f64, String)> = vs.ticks().into_iter().map(|v| (v, number_text(set.c.fonts, &vf, v))).collect();
    let x_labels: Option<Vec<(f64, String)>> = xs.as_ref().map(|s| {
        let f = main.0.and_then(|a| a.child("numFmt")).and_then(|f| f.attr_text("formatCode")).map(|f| f.into_owned()).unwrap_or_default();
        s.ticks().into_iter().map(|v| (v, number_text(set.c.fonts, &f, v))).collect()
    });

    // Room for labels and axis titles.
    let mut r = area;
    let hidden = |a: Option<El>| a.and_then(|a| a.val("tickLblPos")) == Some("none");
    let widest = |l: &[(f64, String)], st: &Arc<CharStyle>| l.iter().map(|t| set.measure(&t.1, st).0).fold(0.0, f32::max);
    let title_of = |a: Option<El>| a.and_then(|a| a.child("title")).map(|t| t.at(&["tx", "rich"]).map(|r| r.text()).or_else(|| points(t.child("tx")).0.into_iter().flatten().next()).unwrap_or_else(|| "Axis Title".into()));
    let (below, beside) = if flat { (main.1, main.0) } else { (main.0, main.1) };
    let (below_st, beside_st) = if flat { (&val_st, &cat_st) } else { (&cat_st, &val_st) };
    if let Some(t) = title_of(below).filter(|_| shown(below)) {
        let st = set.style(below.and_then(|a| a.child("title")).and_then(|t| t.child("txPr").or_else(|| t.at(&["tx", "rich"]))), 1.0, true);
        match placed(below.and_then(|a| a.child("title")), whole) {
            Some(p) => drop(set.put(out, &t, &st, p.0, p.1, 0.0, 0.0)),
            None => r.y1 -= set.put(out, &t, &st, (r.x0 + r.x1) / 2.0, r.y1, 0.5, 1.0).1 * 1.2,
        }
    }
    if let Some(t) = title_of(beside).filter(|_| shown(beside)) {
        let st = set.style(beside.and_then(|a| a.child("title")).and_then(|t| t.child("txPr").or_else(|| t.at(&["tx", "rich"]))), 1.0, true);
        let mut d = Vec::new();
        let (tw, h) = set.put(&mut d, &t, &st, 0.0, 0.0, 0.5, 0.0);
        let own = placed(beside.and_then(|a| a.child("title")), whole);
        let (x, y) = own.map_or((r.x0, (r.y0 + r.y1) / 2.0), |p| (p.0, p.1 + tw / 2.0));
        out.push(Draw::group(Matrix::rotate(-90.0).concat(&Matrix::translate(x, y)), d));
        if own.is_none() {
            r.x0 += h * 1.2;
        }
    }
    let gap = val_st.size * 0.4;
    let mut longest_name = 0f32;
    let side_labels = if flat { names.iter().map(|t| set.measure(t, beside_st).0).fold(0.0, f32::max).min(area.width() * 0.35) } else { widest(&value_labels, beside_st) };
    if shown(beside) && !hidden(beside) {
        r.x0 += side_labels + gap;
    }
    if vs2.is_some() {
        let f = format_of(ax2, &groups[second.unwrap()]);
        let l: Vec<(f64, String)> = vs2.as_ref().unwrap().ticks().into_iter().map(|v| (v, number_text(set.c.fonts, &f, v))).collect();
        r.x1 -= widest(&l, &val_st) + gap;
    }
    let line = below_st.size * 1.25;
    // Names under the plot: across if they fit, else turned.
    let mut lean = false;
    if shown(below) && !hidden(below) {
        if !flat && !xy {
            let each = fixed.map_or(r.width(), |f| f.width()) / n as f32;
            longest_name = names.iter().map(|t| set.measure(t, below_st).0).fold(0.0, f32::max);
            let word = names.iter().flat_map(|t| t.split_whitespace()).map(|t| set.measure(t, below_st).0).fold(0.0, f32::max);
            lean = word > each * 1.02 && n > 1;
            let turn = main.0.and_then(|a| a.child("txPr")).and_then(|t| t.child("bodyPr")).and_then(|b| b.num::<f32>("rot")).unwrap_or(0.0);
            lean |= turn < -60_000.0 * 30.0 && turn > -60_000.0 * 360.0;
            let rows = if lean { 1.0 } else { (longest_name / each.max(1.0)).ceil().clamp(1.0, 3.0) };
            r.y1 -= set.outer.len() as f32 * line;
            r.y1 -= if lean { (longest_name * 0.71 + line * 0.8).min(area.height() * 0.4) } else { line * rows + gap * 0.5 };
        } else {
            r.y1 -= line + gap * 0.5;
            let last = if xy { x_labels.as_ref().and_then(|l| l.last()) } else { value_labels.last() };
            r.x1 -= last.map_or(0.0, |l| set.measure(&l.1, below_st).0 / 2.0);
        }
    } else {
        r.y1 -= 2.0;
    }
    r.y0 += val_st.size * 0.5;
    if let Some(f) = fixed {
        r = f;
    }
    if r.width() < 4.0 || r.height() < 4.0 {
        return;
    }
    if let Some(sp) = plot.child("spPr") {
        let fill = drawing::fill_in(sp, colors, set.c.rels).flatten();
        let pen = sp.child("ln").and_then(|l| drawing::line(l, colors, None)).flatten();
        if fill.is_some() || pen.is_some() {
            out.push(path(rect(r.x0, r.y0, r.x1, r.y1), fill, pen));
        }
    }

    // Grid and axes.
    let soft = Pen::new([134; 3], 0.75);
    let grid_pen = |a: Option<El>, n: &str| {
        let g = a?.child(n)?;
        match g.child("spPr").and_then(|p| p.child("ln")) {
            Some(l) => drawing::line(l, colors, Some(&soft)).flatten(),
            None => Some(soft.clone()),
        }
    };
    let axis_pen = |a: Option<El>| match a.and_then(|a| a.child("spPr")).and_then(|p| p.child("ln")) {
        Some(l) => drawing::line(l, colors, Some(&soft)).flatten(),
        None => Some(soft.clone()),
    };
    let value = |s: &Scale, v: f64| if flat { r.x0 + r.width() * s.at(v) } else { r.y1 - r.height() * s.at(v) };
    if let Some(p) = grid_pen(main.1, "majorGridlines") {
        for (v, _) in &value_labels {
            let k = value(&vs, *v);
            let pts = if flat { [(k, r.y0), (k, r.y1)] } else { [(r.x0, k), (r.x1, k)] };
            out.push(path(polyline(&pts, false, false), None, Some(p.clone())));
        }
    }
    if let (Some(p), Some(s)) = (grid_pen(main.0, "majorGridlines"), &xs) {
        for v in s.ticks() {
            let k = r.x0 + r.width() * s.at(v);
            out.push(path(polyline(&[(k, r.y0), (k, r.y1)], false, false), None, Some(p.clone())));
        }
    }
    let flip = main.0.and_then(|a| a.child("scaling")).and_then(|s| s.val("orientation")) == Some("maxMin");
    let slot = if flat { r.height() } else { r.width() } / n as f32;
    let between = groups.iter().any(|g| g.kind == Kind::Bar) || main.1.and_then(|a| a.val("crossBetween")) != Some("midCat");
    // The middle of the place of name `i` along its axis.
    let place = |i: f32| {
        let t = if between { (i + 0.5) / n as f32 } else if n > 1 { i / (n - 1) as f32 } else { 0.5 };
        let t = if flip { 1.0 - t } else { t };
        if flat { r.y1 - r.height() * t } else { r.x0 + r.width() * t }
    };
    let zero = value(&vs, 0f64.clamp(vs.min.min(vs.max), vs.max));
    let zero = if vs.log.is_some() { value(&vs, vs.min) } else { zero };

    // Series: areas below bars below lines.
    let mut texts: Vec<(String, Arc<CharStyle>, f32, f32, f32, f32)> = Vec::new();
    let order = |k: Kind| match k {
        Kind::Area => 0,
        Kind::Bar => 1,
        _ => 2,
    };
    let mut sorted: Vec<usize> = (0..groups.len()).collect();
    sorted.sort_by_key(|i| order(groups[*i].kind));
    for gi in sorted {
        let g = &groups[gi];
        let s2 = if on_second(gi) { vs2.as_ref().unwrap() } else { &vs };
        // Where stacked values start and end.
        let mut up = vec![0f64; n];
        let mut down = vec![0f64; n];
        let sums: Vec<f64> = (0..n).map(|i| g.series.iter().filter_map(|s| s.values.get(i).copied().flatten()).map(|v| v.abs()).sum()).collect();
        let mut below_line: Vec<(f32, f32)> = Vec::new();
        for (k, s) in g.series.iter().enumerate() {
            let mut spans: Vec<Option<(f64, f64)>> = Vec::with_capacity(n);
            for i in 0..n {
                let v = s.values.get(i).copied().flatten();
                spans.push(v.map(|v| {
                    let v = if g.stack == Stack::Share { if sums[i] > 0.0 { v / sums[i] } else { 0.0 } } else { v };
                    if g.stack == Stack::No {
                        return (0.0, v);
                    }
                    let t = if v < 0.0 { &mut down[i] } else { &mut up[i] };
                    let from = *t;
                    *t += v;
                    (from, *t)
                }));
            }
            let st = || set.style(s.labels.or(g.labels).and_then(|l| l.child("txPr")), 1.0, false);
            let pos = s.labels.or(g.labels).and_then(|l| l.val("dLblPos"));
            let name = |i: usize| names.get(i).map_or("", |n| n.as_str());
            match g.kind {
                Kind::Bar => {
                    let m = if g.stack == Stack::No { g.series.len() } else { 1 } as f32;
                    // Bars of a group, with their gap and overlap.
                    let width = slot / (m - (m - 1.0) * g.overlap + g.gap).max(0.05);
                    let total = width * (m - (m - 1.0) * g.overlap);
                    let idx = if g.stack == Stack::No { k as f32 } else { 0.0 };
                    let idx = if flip { m - 1.0 - idx } else { idx };
                    for (i, sp) in spans.iter().enumerate() {
                        let Some((a, b)) = sp else { continue };
                        let mid = place(i as f32);
                        let off = -total / 2.0 + idx * width * (1.0 - g.overlap);
                        let (v0, v1) = (if g.stack == Stack::No { zero } else { value(s2, *a) }, value(s2, *b));
                        let p = if flat { rect(v0, mid - off - width, v1, mid - off) } else { rect(mid + off, v0, mid + off + width, v1) };
                        out.push(path(p, point_fill(s, i, g.vary && g.series.len() == 1 && groups.len() == 1, look, colors), point_pen(s, i)));
                        if let Some(t) = label(set.c.fonts, g, s, i, name(i), 0.0) {
                            let c = if flat { mid - off - width / 2.0 } else { mid + off + width / 2.0 };
                            let up = *b >= *a;
                            let (p, k) = match pos {
                                Some("ctr") => ((v0 + v1) / 2.0, 0.5),
                                Some("inEnd") => (v1, if up == flat { 1.0 } else { 0.0 }),
                                Some("inBase") => (v0, if up == flat { 0.0 } else { 1.0 }),
                                _ if g.stack != Stack::No => ((v0 + v1) / 2.0, 0.5),
                                _ => (v1, if up == flat { 0.0 } else { 1.0 }),
                            };
                            let lift = if k == 0.0 { 2.0 } else if k == 1.0 { -2.0 } else { 0.0 };
                            texts.push(if flat { (t, st(), p + lift, c, k, 0.5) } else { (t, st(), c, p, 0.5, k) });
                        }
                    }
                }
                Kind::Area => {
                    let top: Vec<(f32, f32)> = spans.iter().enumerate().map(|(i, sp)| (place(i as f32), value(s2, sp.map_or(up[i], |s| s.1)))).collect();
                    let mut pts = top.clone();
                    if g.stack == Stack::No || below_line.is_empty() {
                        pts.extend([(top[n - 1].0, zero), (top[0].0, zero)]);
                    } else {
                        pts.extend(below_line.iter().rev());
                    }
                    out.push(path(polyline(&pts, false, true), s.fill.clone(), s.pen.clone()));
                    below_line = top;
                }
                Kind::Line => {
                    // Gaps where there is no value.
                    let pts: Vec<Option<(f32, f32)>> = spans.iter().enumerate().map(|(i, sp)| sp.map(|s| (place(i as f32), value(s2, s.1)))).collect();
                    for run in pts.split(|p| p.is_none()) {
                        let run: Vec<(f32, f32)> = run.iter().flatten().copied().collect();
                        if run.len() > 1 && s.pen.is_some() {
                            out.push(path(polyline(&run, s.smooth, false), None, s.pen.clone()));
                        }
                    }
                    for (i, p) in pts.iter().enumerate().filter_map(|(i, p)| Some((i, (*p)?))) {
                        if let Some((k, size)) = s.marker {
                            mark(out, k, p.0, p.1, size, &s.marker_fill, &None);
                        }
                        if let Some(t) = label(set.c.fonts, g, s, i, name(i), 0.0) {
                            texts.push(match pos {
                                Some("b") => (t, st(), p.0, p.1 + 3.0, 0.5, 0.0),
                                Some("ctr") => (t, st(), p.0, p.1, 0.5, 0.5),
                                Some("l") => (t, st(), p.0 - 4.0, p.1, 1.0, 0.5),
                                Some("t") => (t, st(), p.0, p.1 - 3.0, 0.5, 1.0),
                                _ => (t, st(), p.0 + 4.0, p.1, 0.0, 0.5),
                            });
                        }
                    }
                }
                Kind::Scatter | Kind::Bubble => {
                    let sx = xs.as_ref().unwrap();
                    let biggest = g.series.iter().flat_map(|s| s.sizes.iter().flatten()).fold(0f64, |a, b| a.max(b.abs()));
                    let mut run = Vec::new();
                    let mut dots = Vec::new();
                    for (i, v) in s.values.iter().enumerate() {
                        let x = if s.xs.iter().any(|x| x.is_some()) { s.xs.get(i).copied().flatten() } else { Some(i as f64 + 1.0) };
                        let (Some(x), Some(v)) = (x, v) else { continue };
                        let p = (r.x0 + r.width() * sx.at(x), value(s2, *v));
                        run.push(p);
                        dots.push((i, p));
                    }
                    if g.kind == Kind::Scatter && s.pen.is_some() && run.len() > 1 {
                        out.push(path(polyline(&run, s.smooth, false), None, s.pen.clone()));
                    }
                    for (i, p) in dots {
                        if g.kind == Kind::Bubble {
                            let k = s.sizes.get(i).copied().flatten().unwrap_or(1.0).abs();
                            let rad = r.width().min(r.height()) * 0.125 * if biggest > 0.0 { (k / biggest).sqrt() as f32 } else { 1.0 };
                            let mut e = Path::new();
                            ellipse(&mut e, p.0, p.1, rad, rad);
                            out.push(path(e, point_fill(s, i, false, look, colors), point_pen(s, i)));
                        } else if let Some((k, size)) = s.marker {
                            mark(out, k, p.0, p.1, size, &s.marker_fill, &None);
                        }
                        if let Some(t) = label(set.c.fonts, g, s, i, name(i), 0.0) {
                            texts.push(match pos {
                                Some("t") => (t, st(), p.0, p.1 - 4.0, 0.5, 1.0),
                                Some("b") => (t, st(), p.0, p.1 + 4.0, 0.5, 0.0),
                                Some("l") => (t, st(), p.0 - 5.0, p.1, 1.0, 0.5),
                                Some("ctr") => (t, st(), p.0, p.1, 0.5, 0.5),
                                _ => (t, st(), p.0 + 5.0, p.1, 0.0, 0.5),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(bars) = g.stock {
            let black = Pen::new([0; 3], 0.75);
            let width = slot * 0.25;
            for i in 0..n {
                let all: Vec<f64> = g.series.iter().filter_map(|s| s.values.get(i).copied().flatten()).collect();
                let (Some(a), Some(b)) = (all.first(), all.last()) else { continue };
                let (lo, hi) = range(all.iter());
                let x = place(i as f32);
                let (a, b) = (value(s2, *a), value(s2, *b));
                out.push(path(polyline(&[(x, value(s2, lo)), (x, value(s2, hi))], false, false), None, Some(black.clone())));
                if bars {
                    // White when the last price is the higher one.
                    let c = if b <= a { [255; 3] } else { [0; 3] };
                    out.push(path(rect(x - width, a, x + width, b), Some(Fill::Solid(c, 1.0)), Some(black.clone())));
                } else {
                    if all.len() > 3 {
                        out.push(path(polyline(&[(x - width, a), (x, a)], false, false), None, Some(black.clone())));
                    }
                    out.push(path(polyline(&[(x, b), (x + width, b)], false, false), None, Some(black.clone())));
                }
            }
        }
    }

    // Axes over the series, with their marks and labels.
    let tick = 3.0;
    // Charts that give the place of the plot have no room to make.
    let marks_out = |a: Option<El>| if matches!(a.and_then(|a| a.val("majorTickMark")), Some("none")) { 0.0 } else { tick };
    let gap_of = |a: Option<El>| if fixed.is_some() { 3.0 + marks_out(a) } else { gap };
    let cat_line = if xy { value(&vs, vs.min.max(0.0f64.min(vs.max)).max(vs.min)) } else { zero };
    if shown(main.0) {
        if let Some(p) = axis_pen(main.0) {
            let pts = if flat { [(cat_line, r.y0), (cat_line, r.y1)] } else { [(r.x0, cat_line), (r.x1, cat_line)] };
            out.push(path(polyline(&pts, false, false), None, Some(p.clone())));
            if !matches!(main.0.and_then(|a| a.val("majorTickMark")), Some("none")) && !xy {
                for i in 0..=n {
                    let t = i as f32 / n as f32;
                    let pts = if flat { [(cat_line - tick, r.y0 + r.height() * t), (cat_line, r.y0 + r.height() * t)] } else { [(r.x0 + r.width() * t, cat_line), (r.x0 + r.width() * t, cat_line + tick)] };
                    out.push(path(polyline(&pts, false, false), None, Some(p.clone())));
                }
            }
        }
        let low = matches!(main.0.and_then(|a| a.val("tickLblPos")), Some("low"));
        if !hidden(main.0) {
            if let Some(l) = &x_labels {
                let s = xs.as_ref().unwrap();
                for (v, t) in l {
                    set.put(out, t, &cat_st, r.x0 + r.width() * s.at(*v), r.y1 + gap_of(main.0) * if fixed.is_some() { 1.0 } else { 0.5 }, 0.5, 0.0);
                }
            } else {
                // Not more names than there is room for.
                let each = if flat || lean { cat_st.size * 1.1 } else { longest_name.min(slot) };
                let skip = main.0.and_then(|a| a.child("tickLblSkip")).and_then(|s| s.num::<usize>("val")).unwrap_or_else(|| (each / slot.max(0.01)).ceil() as usize).max(1);
                for (i, t) in names.iter().enumerate().step_by(skip) {
                    let p = place(i as f32);
                    if flat {
                        let x = if low { r.x0 } else { cat_line.min(r.x1) };
                        let (tw, _) = set.measure(t, &cat_st);
                        let k = if tw > side_labels { side_labels / tw } else { 1.0 };
                        let mut d = Vec::new();
                        set.put(&mut d, t, &cat_st, 0.0, 0.0, 1.0, 0.5);
                        out.push(Draw::group(Matrix::scale(k, 1.0).concat(&Matrix::translate(x - gap, p)), d));
                    } else if lean {
                        let mut d = Vec::new();
                        set.put(&mut d, t, &cat_st, 0.0, 0.0, 1.0, 0.5);
                        out.push(Draw::group(Matrix::rotate(-45.0).concat(&Matrix::translate(p, r.y1 + gap + cat_st.size * 0.3)), d));
                    } else {
                        let y = if low || cat_line > r.y1 - 1.0 { r.y1 } else { cat_line };
                        let (l, _, _) = set.line(t, &cat_st, Some(slot * skip as f32));
                        let mut dy = y + if fixed.is_some() { gap_of(main.0) } else { gap * 0.5 + 1.0 };
                        for l in l.into_iter().take(3) {
                            let k = l.height;
                            draw_line(out, l, p - slot * skip as f32 / 2.0, dy);
                            dy += k;
                        }
                    }
                }
            }
        }
    }
    if shown(main.0) && !hidden(main.0) && !flat && !xy && !set.outer.is_empty() {
        // Names of groups below those of their members, between lines.
        let pen = axis_pen(main.0);
        let mut y = r.y1 + gap_of(main.0) + if lean { (longest_name * 0.71).min(area.height() * 0.4) } else { line };
        for level in &set.outer {
            for (k, (from, t)) in level.iter().enumerate() {
                let to = level.get(k + 1).map_or(n, |l| l.0).min(n);
                let (a, b) = (r.x0 + slot * *from as f32, r.x0 + slot * to as f32);
                set.put(out, t, &cat_st, (a + b) / 2.0, y, 0.5, 0.0);
                for x in [a, b] {
                    if let Some(p) = &pen {
                        out.push(path(polyline(&[(x, r.y1), (x, y + line)], false, false), None, Some(p.clone())));
                    }
                }
            }
            y += line;
        }
    }
    if shown(main.1) {
        let pen = axis_pen(main.1);
        if let Some(p) = &pen {
            let pts = if flat { [(r.x0, r.y1), (r.x1, r.y1)] } else { [(r.x0, r.y0), (r.x0, r.y1)] };
            out.push(path(polyline(&pts, false, false), None, Some(p.clone())));
        }
        let marks = !matches!(main.1.and_then(|a| a.val("majorTickMark")), Some("none"));
        for (v, t) in &value_labels {
            let k = value(&vs, *v);
            if let Some(p) = pen.as_ref().filter(|_| marks) {
                let pts = if flat { [(k, r.y1), (k, r.y1 + tick)] } else { [(r.x0 - tick, k), (r.x0, k)] };
                out.push(path(polyline(&pts, false, false), None, Some(p.clone())));
            }
            if !hidden(main.1) {
                if flat {
                    set.put(out, t, &val_st, k, r.y1 + gap_of(main.1) * if fixed.is_some() { 1.0 } else { 0.5 }, 0.5, 0.0);
                } else {
                    set.put(out, t, &val_st, r.x0 - gap_of(main.1), k, 1.0, 0.5);
                }
            }
        }
    }
    if let (Some(s), true) = (&vs2, shown(ax2)) {
        let f = format_of(ax2, &groups[second.unwrap()]);
        for v in s.ticks() {
            let k = value(s, v);
            if !flat {
                set.put(out, &number_text(set.c.fonts, &f, v), &val_st, r.x1 + gap, k, 0.0, 0.5);
            }
        }
    }
    for (t, st, x, y, ax, ay) in texts {
        set.put(out, &t, &st, x, y, ax, ay);
    }
}
