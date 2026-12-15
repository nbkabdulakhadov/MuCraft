//! Charts, written as DrawingML ones.

use super::super::dom::{Dom, El};
use super::super::word::{escape, Chars};
use super::formats::{self, address, ranges, split};
use super::shapes::{paint, Style, Target};
use super::text::gather;
use super::{body, color, len, percent, prop, Chain, Odf};
use std::collections::HashMap;
use std::fmt::Write;

/// Colours of series that name none.
const COLORS: [[u8; 3]; 12] = [[0, 69, 134], [255, 66, 14], [255, 211, 32], [87, 157, 28], [126, 0, 33], [131, 202, 255], [49, 64, 4], [174, 207, 0], [75, 31, 111], [255, 149, 14], [197, 0, 11], [0, 132, 209]];

/// The number in a cell, what it shows and the style it has.
type Cell<'a> = (Option<f64>, String, Option<&'a str>);

/// The cells of a table that have something in them.
#[derive(Default)]
struct Grid<'a> {
    cells: HashMap<(u32, u32), Cell<'a>>,
    /// Where the cells of a range of the document are kept here.
    from: Vec<(String, (u32, u32))>,
    size: (u32, u32),
}

fn grid<'a>(t: El<'a>) -> Grid<'a> {
    let mut g = Grid::default();
    let mut row = 0u32;
    gather(t, false, &mut |e, _| {
        if e.name() != "table-row" {
            return;
        }
        let times = e.num::<u32>("number-rows-repeated").unwrap_or(1).max(1);
        let mut col = 0u32;
        for k in e.elements().filter(|k| matches!(k.name(), "table-cell" | "covered-table-cell")) {
            let n = k.num::<u32>("number-columns-repeated").unwrap_or(1).max(1);
            let shown: Vec<String> = k.elements().filter(|p| p.name() == "p").map(|p| p.text()).collect();
            let shown = shown.join("\n");
            let value = match k.attr("value-type") {
                Some("date") => k.attr("date-value").and_then(formats::date),
                Some("time") => k.attr("time-value").and_then(formats::time),
                Some("string") => None,
                _ => k.num::<f64>("value").or_else(|| shown.trim().parse().ok()),
            }
            .filter(|v| v.is_finite());
            if value.is_some() || !shown.is_empty() {
                for i in 0..times.min(1000) {
                    for j in 0..n.min(1000) {
                        g.cells.insert((row + i, col + j), (value, shown.clone(), k.attr("style-name")));
                    }
                }
                g.size = (g.size.0.max(row + times.min(1000)), g.size.1.max(col + n.min(1000)));
            }
            for d in k.elements().filter(|d| d.name() == "g").filter_map(|d| d.child("desc")) {
                g.from.push((plain(&d.text()), (row, col)));
            }
            col = col.saturating_add(n);
        }
        row = row.saturating_add(times);
    });
    g
}

/// An address without what makes no difference.
fn plain(a: &str) -> String {
    a.chars().filter(|c| !matches!(c, '$' | '\'')).collect::<String>().trim().to_string()
}

/// Whether a style tells how a line looks, but not that there is none.
fn lined(chain: &[El]) -> bool {
    ["stroke-width", "stroke-color"].into_iter().any(|n| prop(chain, "graphic-properties", n).is_some())
}

/// A plain fill in the colour of a style, or in the usual one.
fn solid(chain: &[El], usual: [u8; 3]) -> String {
    let c = prop(chain, "graphic-properties", "fill-color").and_then(color).unwrap_or(usual);
    let alpha = prop(chain, "graphic-properties", "opacity").and_then(percent).filter(|a| *a < 1.0);
    let alpha = alpha.map(|a| format!("<alpha val=\"{}\"/>", (a * 100_000.0) as i64)).unwrap_or_default();
    format!("<solidFill><srgbClr val=\"{}\">{alpha}</srgbClr></solidFill>", super::super::word::hex(c))
}

/// A chart does not show pictures of its own here.
struct Nothing;

impl<'a> Target<'a> for Nothing {
    fn word(&self) -> bool {
        false
    }
    fn image(&mut self, _: &str, _: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<String> {
        None
    }
    fn chart(&mut self, _: String) -> String {
        String::new()
    }
    fn text(&mut self, _: El<'a>, _: &Style<'a>) -> String {
        String::new()
    }
}

struct Reader<'r, 'a> {
    /// The document that the chart is in.
    doc: &'r Odf<'a>,
    c: &'r Odf<'r>,
    sheets: HashMap<String, Option<Grid<'a>>>,
    local: Grid<'r>,
    /// Series are the rows of their tables.
    across: bool,
    /// Names of groups of names, the innermost level first.
    outer: Vec<Vec<(usize, String)>>,
    /// The next line of the local table that nobody asked for yet.
    next: u32,
    size: (f32, f32),
    out: String,
}

/// The chart in `e`, whose styles are in it or in `styles`, for a frame.
pub fn read(o: &Odf, e: El, styles: Option<&Dom>, _size: (f32, f32)) -> Option<String> {
    let c = Odf::new(e, styles.map(|s| s.root()), o.files);
    let body = c.body?;
    let chart = body.child("chart").map(|b| if b.child("plot-area").is_some() { b } else { b.child("chart").unwrap_or(b) })?;
    let plot = chart.child("plot-area")?;
    let local = chart.elements().find(|t| t.name() == "table").map(grid).unwrap_or_default();
    let size = (chart.attr("width").and_then(len).unwrap_or(400.0).max(1.0), chart.attr("height").and_then(len).unwrap_or(300.0).max(1.0));
    let across = {
        let s = c.chain(0, "chart", plot.attr("style-name").unwrap_or(""));
        prop(&s, "chart-properties", "series-source") == Some("rows")
    };
    let mut r = Reader { doc: o, c: &c, sheets: HashMap::new(), local, across, outer: Vec::new(), next: 1, size, out: String::new() };
    r.chart(chart, plot);
    Some(r.out)
}

impl<'r> Reader<'r, '_> {
    fn chain(&self, e: El<'r>) -> Chain<'r> {
        self.c.chain(0, "chart", e.attr("style-name").unwrap_or(""))
    }

    /// The cells of a list of addresses, in order.
    fn cells(&mut self, list: &str) -> Vec<(Option<f64>, String)> {
        let mut out = Vec::new();
        for a in split(list, |c| c.is_whitespace()).into_iter().filter(|a| !a.is_empty()) {
            let Some(r) = ranges(a).first().copied() else { continue };
            let name = address(split(a, |c| c == ':')[0]).0.unwrap_or("").trim_matches('\'').to_string();
            let count = (r[2] - r[0] + 1) as usize * (r[3] - r[1] + 1) as usize;
            if count > 200_000 {
                continue;
            }
            // Of names in several levels the innermost.
            let pick = |g: &Grid, r: [u32; 4]| -> Vec<(Option<f64>, String)> {
                let r = match (r[2] > r[0], r[3] > r[1]) {
                    (true, true) if self.across => [r[2], r[1], r[2], r[3]],
                    (true, true) => [r[0], r[3], r[2], r[3]],
                    _ => r,
                };
                (r[0]..=r[2]).flat_map(|i| (r[1]..=r[3]).map(move |j| (i, j))).map(|k| g.cells.get(&k).map(|c| (c.0, c.1.clone())).unwrap_or_default()).collect()
            };
            if name == "local-table" {
                out.extend(pick(&self.local, r));
                continue;
            }
            let doc = self.doc;
            let sheet = self.sheets.entry(name.clone()).or_insert_with(|| doc.body.and_then(|b| b.child("spreadsheet").unwrap_or(b).elements().find(|t| t.name() == "table" && t.attr_text("name").is_some_and(|n| n == name))).map(grid));
            if let Some(g) = sheet {
                out.extend(pick(g, r));
                continue;
            }
            // What was kept of it, by its address or by its order.
            let n = match (r[2] > r[0], r[3] > r[1]) {
                (true, true) if self.across => r[3] - r[1] + 1,
                (true, true) => r[2] - r[0] + 1,
                _ => count as u32,
            };
            let want = plain(a);
            let at = self.local.from.iter().find(|f| f.0 == want || f.0.split(':').next() == Some(want.as_str())).map(|f| f.1);
            let rows = self.across && self.local.from.iter().any(|f| f.1 .0 > 1 && f.1 .1 <= 1);
            let at = at.unwrap_or_else(|| {
                let k = self.next;
                self.next += 1;
                if rows { (k, 1) } else { (1, k) }
            });
            let cells = (0..n).map(|i| if rows { (at.0, at.1 + i) } else { (at.0 + i, at.1) });
            out.extend(cells.map(|k| self.local.cells.get(&k).map(|c| (c.0, c.1.clone())).unwrap_or_default()));
        }
        out
    }

    /// A column of the table kept with the chart, without its head.
    fn line(&self, col: u32) -> Vec<(Option<f64>, String)> {
        (1..self.local.size.0).map(|r| self.local.cells.get(&(r, col)).map(|c| (c.0, c.1.clone())).unwrap_or_default()).collect()
    }

    /// The format of the numbers in a range of the document.
    fn format(&self, list: &str) -> String {
        let a = split(list, |c| c.is_whitespace())[0];
        let name = address(split(a, |c| c == ':')[0]).0.unwrap_or("").trim_matches('\'');
        let (Some(r), Some(Some(g))) = (ranges(a).first().copied(), self.sheets.get(name)) else { return String::new() };
        let style = g.cells.get(&(r[0], r[1])).and_then(|c| c.2);
        let Some(s) = style else { return String::new() };
        let chain = self.doc.chain(0, "table-cell", s);
        chain.iter().find_map(|s| s.attr("data-style-name")).map(|n| formats::code(self.doc, n, 0)).unwrap_or_default()
    }

    fn values(&mut self, tag: &str, v: &[(Option<f64>, String)], format: &str) {
        let s = &mut self.out;
        let _ = write!(s, "<{tag}><numLit><formatCode>");
        escape(s, format);
        let _ = write!(s, "</formatCode><ptCount val=\"{}\"/>", v.len());
        for (i, (n, _)) in v.iter().enumerate() {
            if let Some(n) = n {
                let _ = write!(s, "<pt idx=\"{i}\"><v>{n}</v></pt>");
            }
        }
        let _ = write!(s, "</numLit></{tag}>");
    }

    fn names(&mut self, v: &[String]) {
        let s = &mut self.out;
        let _ = write!(s, "<cat><multiLvlStrRef><multiLvlStrCache><ptCount val=\"{}\"/>", v.len());
        let first: Vec<(usize, String)> = v.iter().cloned().enumerate().collect();
        for level in std::iter::once(&first).chain(&self.outer) {
            s.push_str("<lvl>");
            for (i, t) in level {
                let _ = write!(s, "<pt idx=\"{i}\"><v>");
                escape(s, t);
                s.push_str("</v></pt>");
            }
            s.push_str("</lvl>");
        }
        s.push_str("</multiLvlStrCache></multiLvlStrRef></cat>");
    }

    /// The names of groups in a range with several levels of them.
    fn groups(&mut self, list: &str) -> Vec<Vec<(usize, String)>> {
        let Some(r) = ranges(list).first().copied() else { return Vec::new() };
        if r[2] == r[0] || r[3] == r[1] {
            return Vec::new();
        }
        let name = address(split(list, |c| c == ':')[0]).0.unwrap_or("").trim_matches('\'').to_string();
        let g = match self.sheets.get(&name) {
            Some(Some(g)) => g,
            _ => return Vec::new(),
        };
        let (levels, n) = if self.across { (r[2] - r[0], r[3] - r[1] + 1) } else { (r[3] - r[1], r[2] - r[0] + 1) };
        (0..levels.min(8))
            .rev()
            .map(|l| (0..n.min(10_000)).filter_map(|i| g.cells.get(&if self.across { (r[0] + l, r[1] + i) } else { (r[0] + i, r[1] + l) }).filter(|c| !c.1.is_empty()).map(|c| (i as usize, c.1.clone()))).collect())
            .collect()
    }

    /// Where an element is, with its size when that counts.
    fn layout(&mut self, e: El, inner: Option<bool>) -> bool {
        let v = |n: &str, of: f32| e.attr(n).and_then(len).map(|v| v / of);
        let (Some(x), Some(y)) = (v("x", self.size.0), v("y", self.size.1)) else { return false };
        let s = &mut self.out;
        s.push_str("<layout><manualLayout>");
        if let Some(i) = inner {
            let _ = write!(s, "<layoutTarget val=\"{}\"/>", if i { "inner" } else { "outer" });
        }
        let _ = write!(s, "<xMode val=\"edge\"/><yMode val=\"edge\"/><x val=\"{x}\"/><y val=\"{y}\"/>");
        if let (Some(w), Some(h), true) = (v("width", self.size.0), v("height", self.size.1), inner.is_some()) {
            let _ = write!(s, "<w val=\"{w}\"/><h val=\"{h}\"/>");
        }
        s.push_str("</manualLayout></layout>");
        true
    }

    /// `spPr` with the fill and the line of a style. What has a line at all
    /// has one unless it says otherwise.
    fn look(&mut self, chain: &[El<'r>], closed: bool, plain: bool) {
        self.out.push_str("<spPr>");
        paint(self.c, chain, "graphic-properties", closed, plain || lined(chain), &mut Nothing, &mut self.out);
        self.out.push_str("</spPr>");
    }

    fn chars(&self, chain: &[El<'r>], size: f32) -> Chars {
        self.c.chars(&Chars { font: "Liberation Sans".into(), size, ..Chars::default() }, chain)
    }

    /// `txPr` with the characters of a style, and their turn.
    fn letters(&mut self, chain: &[El<'r>], size: f32) {
        let c = self.chars(chain, size);
        let turn = prop(chain, "chart-properties", "rotation-angle").and_then(|a| a.trim_end_matches("deg").parse::<f32>().ok()).unwrap_or(0.0);
        let turn = if turn > 180.0 { turn - 360.0 } else { turn };
        let _ = write!(self.out, "<txPr><bodyPr rot=\"{}\"/><p><pPr>", (-turn * 60_000.0) as i64);
        body::props(&mut self.out, &c, "defRPr", None);
        self.out.push_str("</pPr></p></txPr>");
    }

    fn rich(&mut self, e: El<'r>, size: f32) {
        let c = self.chars(&self.chain(e), size);
        let t = body::centred(self.c, e, &c);
        let _ = write!(self.out, "<rich><bodyPr/>{t}</rich>");
    }

    fn title(&mut self, e: El<'r>, size: f32) {
        self.out.push_str("<title><tx>");
        self.rich(e, size);
        self.out.push_str("</tx>");
        self.layout(e, None);
        let chain = self.chain(e);
        self.letters(&chain, size);
        self.out.push_str("</title>");
    }

    fn chart(&mut self, chart: El<'r>, plot: El<'r>) {
        self.out.push_str("<chartSpace>");
        let chain = self.chain(chart);
        if prop(&chain, "graphic-properties", "fill").is_none() {
            // Paper is white.
            let mut s = String::from("<spPr><solidFill><srgbClr val=\"FFFFFF\"/></solidFill>");
            paint(self.c, &chain, "graphic-properties", false, lined(&chain), &mut Nothing, &mut s);
            s.push_str("</spPr>");
            self.out.push_str(&s);
        } else {
            self.look(&chain, true, false);
        }
        self.letters(&chain, 10.0);
        self.out.push_str("<chart><autoTitleDeleted val=\"1\"/>");
        for e in chart.elements() {
            match e.name() {
                "title" if e.attr("x").is_none() => self.title(e, 13.0),
                "title" | "subtitle" | "footer" => {
                    self.out.push_str("<note>");
                    self.layout(e, None);
                    self.rich(e, if e.name() == "title" { 13.0 } else { 11.0 });
                    self.out.push_str("</note>");
                }
                "legend" => {
                    let side = match e.attr("legend-position") {
                        Some("top") => "t",
                        Some("bottom") => "b",
                        Some("start" | "top-start" | "bottom-start") => "l",
                        _ => "r",
                    };
                    let side = if matches!(e.attr("legend-expansion"), Some("wide")) && matches!(side, "l" | "r") { "b" } else { side };
                    let _ = write!(self.out, "<legend><legendPos val=\"{side}\"/>");
                    self.layout(e, None);
                    let chain = self.chain(e);
                    if prop(&chain, "graphic-properties", "fill").is_some_and(|f| f != "none") || lined(&chain) {
                        self.look(&chain, true, false);
                    }
                    self.letters(&chain, 10.0);
                    self.out.push_str("</legend>");
                }
                _ => {}
            }
        }
        self.plot(chart, plot);
        self.out.push_str("</chart></chartSpace>");
    }

    fn plot(&mut self, chart: El<'r>, plot: El<'r>) {
        let style = self.chain(plot);
        let get = |n: &str| prop(&style, "chart-properties", n);
        let on = |n: &str| get(n) == Some("true");
        let class = |e: El<'r>| e.attr("class").map(|c| c.rsplit(':').next().unwrap_or(c));
        let whole = class(chart).unwrap_or("bar");
        let flat = on("vertical");
        self.out.push_str("<plotArea>");
        match plot.child("coordinate-region") {
            Some(r) if !matches!(whole, "circle" | "ring" | "radar" | "filled-radar") => drop(self.layout(r, Some(true))),
            _ => drop(self.layout(plot, Some(false))),
        }
        let axes: Vec<El<'r>> = plot.elements().filter(|a| a.name() == "axis").collect();
        // Old charts call them by what they show.
        let dimension = |a: &El<'r>| a.attr("dimension").or(match a.attr("class") {
            Some("category" | "domain") => Some("x"),
            Some("value") => Some("y"),
            Some("series") => Some("z"),
            _ => None,
        });
        let axis = |d: &str, second: bool| axes.iter().filter(|a| dimension(a) == Some(d)).nth(second as usize).copied();
        let names: Vec<String> = match axis("x", false).and_then(|a| a.child("categories")).and_then(|c| c.attr_text("cell-range-address")) {
            Some(r) => {
                let v = self.cells(&r);
                self.outer = self.groups(&r);
                v.into_iter().map(|c| if c.1.is_empty() { c.0.map(|v| v.to_string()).unwrap_or_default() } else { c.1 }).collect()
            }
            None => Vec::new(),
        };
        let series: Vec<El<'r>> = plot.elements().filter(|s| s.name() == "series").collect();
        // Some give no places for anything: names come first in the table.
        let named = matches!(plot.attr("data-source-has-labels"), Some("both" | "row"));
        let bare = series.iter().all(|s| s.attr("values-cell-range-address").is_none());
        let names = if names.is_empty() && bare && named { self.line(0).into_iter().map(|c| c.1).collect() } else { names };

        // Series of one kind and one axis go together.
        let mut groups: Vec<(&str, bool, Vec<(usize, El<'r>)>)> = Vec::new();
        for (i, s) in series.iter().enumerate() {
            let k = class(*s).unwrap_or(whole);
            let k = if whole == "stock" && k != "bar" { "stock" } else { k };
            let second = s.attr("attached-axis").is_some_and(|a| a.starts_with("secondary"));
            match groups.iter_mut().find(|g| g.0 == k && g.1 == second) {
                Some(g) => g.2.push((i, *s)),
                None => groups.push((k, second, vec![(i, *s)])),
            }
        }
        // Series share the places of the first when they name none.
        let mut places: Option<Vec<(Option<f64>, String)>> = None;
        for (kind, second, list) in groups {
            let y = axis("y", second).or(axis("y", false)).map(|a| self.chain(a));
            let of_axis = |n: &str| y.as_ref().and_then(|y| prop(y, "chart-properties", n));
            let tag = match kind {
                "line" => "lineChart",
                "area" => "areaChart",
                "circle" => "pieChart",
                "ring" => "doughnutChart",
                "scatter" => "scatterChart",
                "bubble" => "bubbleChart",
                "radar" | "filled-radar" => "radarChart",
                "stock" => "stockChart",
                _ => "barChart",
            };
            let _ = write!(self.out, "<{tag}>");
            let stack = if on("percentage") { "percentStacked" } else if on("stacked") { "stacked" } else if tag == "barChart" { "clustered" } else { "standard" };
            let _ = write!(self.out, "<grouping val=\"{stack}\"/>");
            match tag {
                "barChart" => {
                    let gap = of_axis("gap-width").and_then(|v| v.parse::<f32>().ok()).unwrap_or(100.0);
                    let over = of_axis("overlap").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                    let over = if stack == "clustered" { over } else { 100.0 };
                    let _ = write!(self.out, "<barDir val=\"{}\"/><gapWidth val=\"{gap}\"/><overlap val=\"{over}\"/><varyColors val=\"0\"/>", if flat { "bar" } else { "col" });
                }
                "pieChart" | "doughnutChart" => {
                    // From the right against the clock to from the top with it.
                    let from = get("angle-offset").and_then(|v| v.trim_end_matches("deg").parse::<f32>().ok()).unwrap_or(90.0);
                    let clock = y.as_ref().or(None).and_then(|y| prop(y, "chart-properties", "reverse-direction")) == Some("true");
                    let hole = get("hole-size").and_then(percent).unwrap_or(0.5) * 100.0;
                    let _ = write!(self.out, "<varyColors val=\"1\"/><firstSliceAng val=\"{}\"/><counter val=\"{}\"/><holeSize val=\"{hole}\"/>", (90.0 - from).rem_euclid(360.0), !clock as u8);
                }
                "scatterChart" => self.out.push_str("<scatterStyle val=\"lineMarker\"/><varyColors val=\"0\"/>"),
                "radarChart" => {
                    let _ = write!(self.out, "<radarStyle val=\"{}\"/>", if kind == "filled-radar" { "filled" } else { "marker" });
                }
                "stockChart" if on("japanese-candle-stick") => self.out.push_str("<upDownBars/>"),
                "lineChart" => self.out.push_str("<marker val=\"1\"/>"),
                _ => {}
            }
            let pie = matches!(tag, "pieChart" | "doughnutChart");
            for (i, s) in list {
                self.series(s, i, tag, &style, &names, &mut places, pie);
            }
            let (a, b) = if second { (3, 4) } else { (1, 2) };
            if !pie {
                let _ = write!(self.out, "<axId val=\"{a}\"/><axId val=\"{b}\"/>");
            }
            let _ = write!(self.out, "</{tag}>");
        }
        let xy = matches!(whole, "scatter" | "bubble");
        if !matches!(whole, "circle" | "ring") {
            let code = series.first().and_then(|s| s.attr_text("values-cell-range-address")).map(|r| self.format(&r)).unwrap_or_default();
            let code = if on("percentage") { "0%".to_string() } else { code };
            let between = !matches!(whole, "line" | "area") || series.iter().any(|s| class(*s) == Some("bar"));
            for second in [false, true] {
                let y = axis("y", second);
                if second && y.is_none() {
                    break;
                }
                let x = if second { None } else { axis("x", false) };
                let (a, b) = if second { (3, 4) } else { (1, 2) };
                self.axis(x, if xy { "valAx" } else { "catAx" }, a, b, if flat { "l" } else { "b" }, "", true);
                self.axis(y, "valAx", b, a, if flat { "b" } else if second { "r" } else { "l" }, &code, between);
            }
        }
        if let Some(w) = plot.child("wall") {
            let chain = self.chain(w);
            self.look(&chain, true, false);
        }
        self.out.push_str("</plotArea>");
    }

    #[allow(clippy::too_many_arguments)]
    fn series(&mut self, s: El<'r>, i: usize, tag: &str, plot: &Chain<'r>, names: &[String], places: &mut Option<Vec<(Option<f64>, String)>>, pie: bool) {
        let own = self.chain(s);
        // What the series does not say the plot does.
        let chain: Vec<El<'r>> = own.iter().chain(plot.iter()).copied().collect();
        let get = |n: &str| prop(&chain, "chart-properties", n);
        let _ = write!(self.out, "<ser><idx val=\"{i}\"/><order val=\"{i}\"/>");
        let domains: Vec<String> = s.elements().filter(|d| d.name() == "domain").filter_map(|d| d.attr_text("cell-range-address")).map(|d| d.into_owned()).collect();
        let values = s.attr_text("values-cell-range-address").unwrap_or_default().into_owned();
        let xs: Vec<Vec<(Option<f64>, String)>> = domains.iter().map(|d| self.cells(d)).collect();
        let first = matches!(tag, "scatterChart") as u32;
        let (v, xs) = if values.is_empty() {
            let x = if first > 0 { vec![self.line(1)] } else { xs };
            (self.line(i as u32 + 1 + first), x)
        } else {
            (self.cells(&values), xs)
        };
        let name = match s.attr_text("label-cell-address") {
            Some(l) => {
                let l = l.into_owned();
                let t: Vec<String> = self.cells(&l).into_iter().map(|c| c.1).filter(|t| !t.is_empty()).collect();
                t.join(" ")
            }
            None if values.is_empty() => self.local.cells.get(&(0, i as u32 + 1 + first)).map(|c| c.1.clone()).unwrap_or_default(),
            None => String::new(),
        };
        let name = if name.is_empty() {
            match ranges(split(&values, |c| c.is_whitespace())[0]).first() {
                Some(r) if self.across => format!("Row {}", r[0] + 1),
                Some(r) => format!("Column {}", super::super::book::column(r[1])),
                None => format!("Series {}", i + 1),
            }
        } else {
            name
        };
        self.out.push_str("<tx><v>");
        escape(&mut self.out, &name);
        self.out.push_str("</v></tx>");

        let line = matches!(tag, "lineChart" | "scatterChart" | "radarChart" | "stockChart");
        let base = COLORS[i % COLORS.len()];
        self.out.push_str("<spPr>");
        let graphic = |n: &str| prop(&own, "graphic-properties", n);
        let mut inside = String::new();
        paint(self.c, &own, "graphic-properties", true, line || lined(&own), &mut Nothing, &mut inside);
        if graphic("fill").is_none_or(|f| f == "solid") {
            // paint() starts with the fill it has.
            let end = inside.find("<ln").unwrap_or(0);
            inside.replace_range(..end, &solid(&own, base));
        }
        if line && (get("lines") == Some("false") || tag == "stockChart") {
            let at = inside.find("<ln").unwrap_or(inside.len());
            inside.replace_range(at.., "<ln><noFill/></ln>");
        } else if line && graphic("stroke-color").is_none() {
            let width = graphic("stroke-width").and_then(len).unwrap_or(2.27).max(0.25);
            let at = inside.find("<ln").unwrap_or(inside.len());
            inside.replace_range(at.., &format!("<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill><round/></ln>", super::super::word::emu(width), super::super::word::hex(base)));
        }
        self.out.push_str(&inside);
        self.out.push_str("</spPr>");
        if line {
            let kind = match get("symbol-type") {
                Some("automatic") => ["square", "diamond", "arrow-down", "arrow-up", "arrow-right", "arrow-left", "bow-tie", "hourglass", "circle", "star", "x", "plus", "asterisk", "horizontal-bar", "vertical-bar"][i % 15],
                Some("named-symbol") => get("symbol-name").unwrap_or("square"),
                _ => "none",
            };
            let size = get("symbol-width").and_then(len).unwrap_or(7.0);
            let fill = graphic("fill-color").and_then(color).or_else(|| graphic("stroke-color").and_then(color)).unwrap_or(base);
            let _ = write!(self.out, "<marker><symbol val=\"{kind}\"/><size val=\"{size}\"/><spPr><solidFill><srgbClr val=\"{}\"/></solidFill></spPr></marker>", super::super::word::hex(fill));
        }
        // Points that look different.
        let mut at = 0usize;
        let mut labels: Vec<(usize, El<'r>)> = Vec::new();
        for p in s.elements().filter(|p| p.name() == "data-point") {
            let n = p.num::<usize>("repeated").unwrap_or(1).clamp(1, 100_000);
            if p.child("data-label").is_some() {
                labels.push((at, p));
            }
            if p.attr("style-name").is_some() {
                let look = self.chain(p);
                let has = prop(&look, "graphic-properties", "fill-color").is_some() || prop(&look, "graphic-properties", "fill").is_some();
                let plain = prop(&look, "graphic-properties", "fill").is_none_or(|f| f == "solid");
                for k in at..at + n.min(1000) {
                    let _ = write!(self.out, "<dPt><idx val=\"{k}\"/>");
                    if has && plain {
                        let mut s = String::from("<spPr>");
                        s.push_str(&solid(&look, if pie { COLORS[k % COLORS.len()] } else { base }));
                        paint(self.c, &look, "graphic-properties", false, lined(&look), &mut Nothing, &mut s);
                        s.push_str("</spPr>");
                        self.out.push_str(&s);
                    } else if has {
                        self.look(&look, true, false);
                    } else if pie {
                        let _ = write!(self.out, "<spPr><solidFill><srgbClr val=\"{}\"/></solidFill></spPr>", super::super::word::hex(COLORS[k % COLORS.len()]));
                    }
                    self.out.push_str("</dPt>");
                }
            } else if pie {
                for k in at..at + n.min(1000) {
                    let _ = write!(self.out, "<dPt><idx val=\"{k}\"/><spPr><solidFill><srgbClr val=\"{}\"/></solidFill></spPr></dPt>", super::super::word::hex(COLORS[k % COLORS.len()]));
                }
            }
            at += n;
        }
        for k in at..if pie { v.len().min(1000) } else { at } {
            let _ = write!(self.out, "<dPt><idx val=\"{k}\"/><spPr><solidFill><srgbClr val=\"{}\"/></solidFill></spPr></dPt>", super::super::word::hex(COLORS[k % COLORS.len()]));
        }
        self.labels(&chain, &labels);
        let format = self.format(&values);
        match tag {
            "scatterChart" | "bubbleChart" => {
                // A bubble has its heights before its places.
                let (x, y) = if tag == "bubbleChart" { (xs.get(1), xs.first()) } else { (xs.first(), None) };
                if x.is_some() {
                    *places = x.cloned();
                }
                if let Some(x) = places.clone() {
                    self.values("xVal", &x, "");
                }
                match y {
                    Some(y) => {
                        let y = y.clone();
                        self.values("yVal", &y, &format);
                        self.values("bubbleSize", &v, "");
                    }
                    None if tag == "bubbleChart" => {
                        self.values("yVal", &v, &format);
                    }
                    None => self.values("yVal", &v, &format),
                }
                if !names.is_empty() {
                    self.names(names);
                }
            }
            _ => {
                if names.is_empty() {
                    let n: Vec<String> = (1..=v.len()).map(|n| n.to_string()).collect();
                    self.names(&n);
                } else {
                    self.names(names);
                }
                self.values("val", &v, &format);
            }
        }
        if matches!(get("interpolation"), Some(k) if k.contains("spline")) {
            self.out.push_str("<smooth val=\"1\"/>");
        }
        self.out.push_str("</ser>");
    }

    /// What is written at the points.
    fn labels(&mut self, chain: &[El<'r>], own: &[(usize, El<'r>)]) {
        let shows = |chain: &[El<'r>]| -> Option<String> {
            let get = |n: &str| prop(chain, "chart-properties", n);
            let number = get("data-label-number").unwrap_or("none");
            let on = |n: &str| (get(n) == Some("true")) as u8;
            let v = (matches!(number, "value" | "value-and-percentage") as u8, matches!(number, "percentage" | "value-and-percentage") as u8, on("data-label-text"), on("data-label-series"));
            if v == (0, 0, 0, 0) {
                return None;
            }
            let mut s = format!("<showVal val=\"{}\"/><showPercent val=\"{}\"/><showCatName val=\"{}\"/><showSerName val=\"{}\"/>", v.0, v.1, v.2, v.3);
            let at = match get("label-position") {
                Some("top") => "t",
                Some("bottom") => "b",
                Some("left") => "l",
                Some("right") => "r",
                Some("center") => "ctr",
                Some("inside") => "inEnd",
                Some("outside" | "avoid-overlap") => "outEnd",
                Some("near-origin") => "inBase",
                _ => "",
            };
            if !at.is_empty() {
                let _ = write!(s, "<dLblPos val=\"{at}\"/>");
            }
            let sep = chain.iter().flat_map(|c| c.elements()).filter_map(|p| p.child("label-separator")).map(|l| l.elements().map(|p| if p.child("line-break").is_some() { "\n".to_string() } else { p.text() }).collect::<String>()).next();
            s.push_str("<separator>");
            escape(&mut s, &sep.filter(|t| !t.is_empty()).unwrap_or_else(|| " ".into()));
            s.push_str("</separator>");
            Some(s)
        };
        let all = shows(chain);
        if all.is_none() && own.is_empty() {
            return;
        }
        self.out.push_str("<dLbls>");
        for (i, p) in own {
            let _ = write!(self.out, "<dLbl><idx val=\"{i}\"/>");
            if let Some(l) = p.child("data-label").filter(|l| !l.text().trim().is_empty()) {
                self.out.push_str("<tx>");
                self.rich(l, 10.0);
                self.out.push_str("</tx>");
            }
            self.out.push_str("</dLbl>");
        }
        if let Some(s) = all {
            self.out.push_str(&s);
            let code = chain.iter().find_map(|c| c.attr("data-style-name")).map(|n| formats::code(self.c, n, 0)).filter(|c| !c.is_empty());
            if let (Some(code), true) = (code, prop(chain, "chart-properties", "link-data-style-to-source") == Some("false")) {
                self.out.push_str("<numFmt sourceLinked=\"0\" formatCode=\"");
                escape(&mut self.out, &code);
                self.out.push_str("\"/>");
            }
            self.letters(chain, 10.0);
        }
        self.out.push_str("</dLbls>");
    }

    #[allow(clippy::too_many_arguments)]
    fn axis(&mut self, e: Option<El<'r>>, tag: &str, id: u8, other: u8, side: &str, source: &str, between: bool) {
        let chain = e.map(|e| self.chain(e)).unwrap_or_default();
        let get = |n: &str| prop(&chain, "chart-properties", n);
        let _ = write!(self.out, "<{tag}><axId val=\"{id}\"/><scaling><orientation val=\"{}\"/>", if get("reverse-direction") == Some("true") { "maxMin" } else { "minMax" });
        for (n, t) in [("minimum", "min"), ("maximum", "max")] {
            if let Some(v) = get(n).and_then(|v| v.parse::<f64>().ok()) {
                let _ = write!(self.out, "<{t} val=\"{v}\"/>");
            }
        }
        if get("logarithmic") == Some("true") {
            self.out.push_str("<logBase val=\"10\"/>");
        }
        let gone = e.is_none() || get("visible") == Some("false") && get("display-label") != Some("true");
        let _ = write!(self.out, "</scaling><delete val=\"{}\"/><axPos val=\"{side}\"/>", gone as u8);
        for g in e.into_iter().flat_map(|e| e.elements()).filter(|g| g.name() == "grid") {
            let t = if g.attr("class") == Some("minor") { "minorGridlines" } else { "majorGridlines" };
            let _ = write!(self.out, "<{t}>");
            let look = self.chain(g);
            if prop(&look, "graphic-properties", "stroke-color").is_some() || prop(&look, "graphic-properties", "stroke").is_some() {
                self.look(&look, false, true);
            } else {
                self.out.push_str("<spPr><ln w=\"3175\"><solidFill><srgbClr val=\"B3B3B3\"/></solidFill></ln></spPr>");
            }
            let _ = write!(self.out, "</{t}>");
        }
        if let Some(t) = e.and_then(|e| e.child("title")) {
            self.title(t, 9.0);
        }
        let own = chain.iter().find_map(|c| c.attr("data-style-name")).map(|n| formats::code(self.c, n, 0)).unwrap_or_default();
        // Values of sheets bring their formats, others have them here.
        let linked = get("link-data-style-to-source") == Some("true");
        let shares = source == "0%";
        let code = if shares && !own.contains('%') || linked && !source.is_empty() { source.to_string() } else { own };
        let _ = write!(self.out, "<numFmt sourceLinked=\"{}\" formatCode=\"", (code.is_empty() || linked && source.is_empty()) as u8);
        escape(&mut self.out, &code);
        self.out.push_str("\"/>");
        let out = get("tick-marks-major-outer") != Some("false");
        let labels = if get("display-label") == Some("false") { "none" } else if matches!(get("axis-label-position"), Some("outside-start")) { "low" } else { "nextTo" };
        let _ = write!(self.out, "<majorTickMark val=\"{}\"/><tickLblPos val=\"{labels}\"/>", if out { "out" } else { "none" });
        if get("visible") == Some("false") {
            self.out.push_str("<spPr><ln><noFill/></ln></spPr>");
        } else if prop(&chain, "graphic-properties", "stroke-color").is_some() || prop(&chain, "graphic-properties", "stroke").is_some() {
            self.look(&chain, false, true);
        } else {
            self.out.push_str("<spPr><ln w=\"3175\"><solidFill><srgbClr val=\"B3B3B3\"/></solidFill></ln></spPr>");
        }
        self.letters(&chain, 10.0);
        let _ = write!(self.out, "<crossAx val=\"{other}\"/><crossBetween val=\"{}\"/>", if between { "between" } else { "midCat" });
        if let Some(v) = get("interval-major").and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0) {
            let _ = write!(self.out, "<majorUnit val=\"{v}\"/>");
        }
        let _ = write!(self.out, "</{tag}>");
    }
}
