//! Word tables: their grid, styles with conditional parts, borders and
//! merged cells, with the cells' contents laid out.

use super::docx::{flatten, table_width, Base, Doc, Part as DocPart};
use super::dom::{is_on, El};
use super::draw::Draw;
use super::flow::{self, Anchor, Block, Cell, Flow, Part, Place, Rel, Row, Table, Wrap};
use super::props::{border, shading, twips, Border};
use crate::geom::Matrix;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
enum Merge {
    No,
    Start,
    Goes,
}

struct CellInfo<'a> {
    el: El<'a>,
    pr: Option<El<'a>>,
    col: usize,
    span: usize,
    merge: Merge,
}

/// A border as given by the table (false) or the cell itself.
type Side = (bool, Option<Border>);

const TOP: usize = 0;
const RIGHT: usize = 1;
const BOTTOM: usize = 2;
const LEFT: usize = 3;
const INSIDE_H: usize = 4;
const INSIDE_V: usize = 5;

/// The borders in a `tblBorders` or `tcBorders` element; outer `None` for
/// those not mentioned.
fn border_set(e: Option<El>) -> [Option<Option<Border>>; 6] {
    let mut out = [None; 6];
    for b in e.into_iter().flat_map(|e| e.elements()) {
        let i = match b.name() {
            "top" => TOP,
            "right" | "end" => RIGHT,
            "bottom" => BOTTOM,
            "left" | "start" => LEFT,
            "insideH" => INSIDE_H,
            "insideV" => INSIDE_V,
            _ => continue,
        };
        out[i] = Some(border(b));
    }
    out
}

/// Which of two borders at the same place is drawn.
fn stronger(a: Side, b: Side) -> Option<Border> {
    match (a.1, b.1) {
        (Some(x), Some(y)) => Some(if a.0 != b.0 { if a.0 { x } else { y } } else if y.width > x.width { y } else { x }),
        (Some(x), None) => (a.0 || !b.0).then_some(x),
        (None, Some(y)) => (b.0 || !a.0).then_some(y),
        _ => None,
    }
}

/// Cell margins in an element: top, right, bottom, left.
fn margins(e: Option<El>, into: &mut [f32; 4]) {
    for m in e.into_iter().flat_map(|e| e.elements()) {
        let i = match m.name() {
            "top" => TOP,
            "right" | "end" => RIGHT,
            "bottom" => BOTTOM,
            "left" | "start" => LEFT,
            _ => continue,
        };
        if let Some(w) = twips(m, "w") {
            into[i] = w.max(0.0);
        }
    }
}

fn on(e: Option<El>) -> bool {
    e.is_some_and(|e| e.attr("val").is_none_or(is_on))
}

pub fn build<'a>(doc: &Doc<'a>, e: El<'a>, width: f32, part: &DocPart<'_>, base: &Base<'a>) -> Option<Table> {
    let pr = e.child("tblPr");
    // The style, what it gives to parts of the table, and which are wanted.
    let style = pr.and_then(|p| p.val("tblStyle")).or(doc.styles.default_table);
    let chain = style.map(|s| doc.styles.chain(s)).unwrap_or_default();
    let mut cond: HashMap<&str, Vec<El<'a>>> = HashMap::new();
    for s in &chain {
        for c in s.elements().filter(|c| c.name() == "tblStylePr") {
            if let Some(t) = c.attr("type") {
                cond.entry(t).or_default().push(c);
            }
        }
    }
    let style_pr = |name: &str| chain.iter().rev().find_map(|s| s.child("tblPr")?.child(name));
    let look = pr.and_then(|p| p.child("tblLook"));
    let bits = look.and_then(|l| l.attr("val")).and_then(|v| u32::from_str_radix(v, 16).ok()).unwrap_or(0x04A0);
    let flag = |name: &str, bit: u32| look.and_then(|l| l.flag(name)).unwrap_or(bits & bit != 0);
    let (first_row, last_row) = (flag("firstRow", 0x20), flag("lastRow", 0x40));
    let (first_col, last_col) = (flag("firstColumn", 0x80), flag("lastColumn", 0x100));
    let (h_bands, v_bands) = (!flag("noHBand", 0x200), !flag("noVBand", 0x400));
    let band = |n: &str| style_pr(n).and_then(|e| e.num::<usize>("val")).unwrap_or(1).max(1);
    let (row_band, col_band) = (band("tblStyleRowBandSize"), band("tblStyleColBandSize"));

    // Rows and cells on the grid.
    let mut rows: Vec<(El, Option<El>, Vec<CellInfo>)> = Vec::new();
    for r in table_rows(e) {
        let trp = r.child("trPr");
        if !doc.asked.tracked && trp.is_some_and(|p| p.child("del").is_some()) {
            continue;
        }
        let mut col = trp.and_then(|p| p.child("gridBefore")).and_then(|g| g.num::<usize>("val")).unwrap_or(0).min(1000);
        let mut cells = Vec::new();
        for c in row_cells(r) {
            let p = c.child("tcPr");
            let span = p.and_then(|p| p.child("gridSpan")).and_then(|g| g.num::<usize>("val")).unwrap_or(1).clamp(1, 1000);
            let merge = match p.and_then(|p| p.child("vMerge")) {
                Some(m) if m.attr("val") == Some("restart") => Merge::Start,
                Some(_) => Merge::Goes,
                None => Merge::No,
            };
            // Cells joined the old way, one by one.
            if p.and_then(|p| p.child("hMerge")).is_some_and(|m| m.attr("val") != Some("restart")) {
                if let Some(last) = cells.last_mut() {
                    let last: &mut CellInfo = last;
                    last.span += span;
                    col += span;
                    continue;
                }
            }
            cells.push(CellInfo { el: c, pr: p, col, span, merge });
            col += span;
        }
        if !cells.is_empty() {
            rows.push((r, trp, cells));
        }
    }
    let nrows = rows.len();
    let ncols = rows.iter().flat_map(|r| r.2.iter()).map(|c| c.col + c.span).max()?;

    // Cell margins.
    let mut pad = [0.0, 5.4, 0.0, 5.4];
    for s in &chain {
        margins(s.at(&["tblPr", "tblCellMar"]), &mut pad);
    }
    margins(pr.and_then(|p| p.child("tblCellMar")), &mut pad);
    let pads: Vec<Vec<[f32; 4]>> = rows
        .iter()
        .map(|r| {
            let own = r.2.iter().map(|c| {
                let mut p = pad;
                margins(c.pr.and_then(|p| p.child("tcMar")), &mut p);
                p
            });
            own.collect()
        })
        .collect();

    // Column widths.
    let mut grid: Vec<f32> = e.child("tblGrid").map(|g| g.elements().filter(|c| c.name() == "gridCol").map(|c| twips(c, "w").unwrap_or(0.0)).collect()).unwrap_or_default();
    grid.resize(ncols, 0.0);
    let total = table_width(pr.and_then(|p| p.child("tblW")), width);
    if grid.iter().any(|w| *w <= 0.0) {
        for r in &rows {
            for c in r.2.iter().filter(|c| c.span == 1) {
                if let (w @ ..=0.0, Some(v)) = (&mut grid[c.col], table_width(c.pr.and_then(|p| p.child("tcW")), total.unwrap_or(width))) {
                    *w = v;
                }
            }
        }
    }
    let unknown = grid.iter().filter(|w| **w <= 0.0).count();
    let no_widths = unknown == ncols && total.is_none();
    if unknown > 0 {
        let known: f32 = grid.iter().sum();
        let rest = ((total.unwrap_or(width) - known) / unknown as f32).max(12.0);
        grid.iter_mut().filter(|w| **w <= 0.0).for_each(|w| *w = rest);
    }
    let sum: f32 = grid.iter().sum();
    if let Some(t) = total.filter(|t| (*t - sum).abs() > 1.0 && style_width_rules(pr)) {
        grid.iter_mut().for_each(|w| *w *= t / sum);
    }

    // Contents, with the formatting of the parts of the style they are in.
    let parts_of = |r: usize, c: &CellInfo| -> Vec<El<'a>> {
        let mut v: Vec<El<'a>> = Vec::new();
        let mut add = |n: &str| v.extend(cond.get(n).into_iter().flatten().copied());
        add("wholeTable");
        let (top, left) = (first_row && r == 0, first_col && c.col == 0);
        let (bottom, right) = (last_row && r + 1 == nrows && nrows > 1, last_col && c.col + c.span == ncols && ncols > 1);
        if v_bands && !left && !right {
            add(if (c.col - first_col as usize) / col_band % 2 == 0 { "band1Vert" } else { "band2Vert" });
        }
        if h_bands && !top && !bottom {
            add(if (r - first_row as usize) / row_band % 2 == 0 { "band1Horz" } else { "band2Horz" });
        }
        for (is, n) in [(left, "firstCol"), (right, "lastCol"), (top, "firstRow"), (bottom, "lastRow"), (top && left, "nwCell"), (top && right, "neCell"), (bottom && left, "swCell"), (bottom && right, "seCell")] {
            if is {
                add(n);
            }
        }
        v
    };
    let mut whole = base.clone();
    whole.cell = true;
    whole.back = None;
    let mut table_shade = None;
    for s in &chain {
        if let Some(p) = s.child("pPr") {
            whole.para.apply(p, &doc.lists);
        }
        if let Some(p) = s.child("rPr") {
            whole.run.apply(p, doc.theme);
        }
        if let Some(x) = s.at(&["tcPr", "shd"]).or_else(|| s.at(&["tblPr", "shd"])) {
            table_shade = shading(x);
        }
    }
    if let Some(x) = pr.and_then(|p| p.child("shd")) {
        table_shade = shading(x);
    }
    let mut shades: Vec<Vec<Option<[u8; 3]>>> = Vec::with_capacity(nrows);
    let mut blocks: Vec<Vec<(Vec<Block>, Option<f32>)>> = Vec::with_capacity(nrows);
    let mut sides: Vec<Vec<[Side; 4]>> = Vec::with_capacity(nrows);
    let mut table_borders: [Option<Border>; 6] = [None; 6];
    for set in chain.iter().map(|s| s.at(&["tblPr", "tblBorders"])).chain([pr.and_then(|p| p.child("tblBorders"))]) {
        for (t, b) in table_borders.iter_mut().zip(border_set(set)) {
            if let Some(b) = b {
                *t = b;
            }
        }
    }
    for (r, (_, trp, cells)) in rows.iter().enumerate() {
        let (mut sh, mut bl, mut sd) = (Vec::new(), Vec::new(), Vec::new());
        for (k, c) in cells.iter().enumerate() {
            let at = parts_of(r, c);
            let mut b = whole.clone();
            let mut shade = table_shade;
            let (top, bottom) = (r == 0, r + 1 == nrows);
            let (left, right) = (c.col == 0, c.col + c.span == ncols);
            let edge = |inner: bool, i: usize, o: usize| (false, table_borders[if inner { i } else { o }]);
            let mut own: [Side; 4] = [edge(!top, INSIDE_H, TOP), edge(!right, INSIDE_V, RIGHT), edge(!bottom, INSIDE_H, BOTTOM), edge(!left, INSIDE_V, LEFT)];
            for p in &at {
                if let Some(x) = p.child("pPr") {
                    b.para.apply(x, &doc.lists);
                }
                if let Some(x) = p.child("rPr") {
                    b.run.apply(x, doc.theme);
                }
                if let Some(x) = p.at(&["tcPr", "shd"]) {
                    shade = shading(x);
                }
                let kind = p.attr("type").unwrap_or("");
                let set = border_set(p.at(&["tcPr", "tcBorders"]));
                // Within a part that covers several cells its inner lines count.
                let across = matches!(kind, "firstRow" | "lastRow" | "band1Horz" | "band2Horz" | "wholeTable");
                let along = matches!(kind, "firstCol" | "lastCol" | "band1Vert" | "band2Vert" | "wholeTable");
                let picks = [
                    if along && !top { INSIDE_H } else { TOP },
                    if across && !right { INSIDE_V } else { RIGHT },
                    if along && !bottom { INSIDE_H } else { BOTTOM },
                    if across && !left { INSIDE_V } else { LEFT },
                ];
                for (o, i) in own.iter_mut().zip(picks) {
                    if let Some(x) = set[i] {
                        *o = (true, x);
                    }
                }
            }
            if let Some(x) = c.pr.and_then(|p| p.child("shd")) {
                shade = shading(x).or(if x.attr("fill") == Some("auto") { None } else { shade });
            }
            let set = border_set(c.pr.and_then(|p| p.child("tcBorders")));
            for (o, x) in own.iter_mut().zip(&set[..4]) {
                if let Some(x) = x {
                    *o = (true, *x);
                }
            }
            b.back = shade.or(base.back);
            let pd = pads[r][k];
            let inner = (grid[c.col..c.col + c.span].iter().sum::<f32>() - pd[LEFT] - pd[RIGHT]).max(1.0);
            let height = trp.and_then(|p| p.child("trHeight")).and_then(|h| twips(h, "val"));
            let turn = match c.pr.and_then(|p| p.val("textDirection")) {
                Some("btLr") => Some(270.0),
                Some("tbRl" | "tbRlV" | "tbLrV") => Some(90.0),
                _ => None,
            };
            let w = if turn.is_some() { height.unwrap_or(120.0) } else { inner };
            let content = if c.merge == Merge::Goes { Vec::new() } else { flatten(&c.el.content()).into_iter().flat_map(|k| doc.block(k, w, part, &b)).collect() };
            bl.push((content, turn));
            sh.push(shade);
            sd.push(own);
        }
        shades.push(sh);
        blocks.push(bl);
        sides.push(sd);
    }

    // Columns grow for words that do not fit, unless their widths are fixed.
    let fixed = pr.and_then(|p| p.child("tblLayout")).is_some_and(|l| l.attr("type") == Some("fixed"));
    if !fixed {
        let (mut min, mut max) = (vec![0f32; ncols], vec![0f32; ncols]);
        for (r, row) in rows.iter().enumerate() {
            for (k, c) in row.2.iter().enumerate().filter(|(_, c)| c.span == 1) {
                let (content, turn) = &blocks[r][k];
                let extra = pads[r][k][LEFT] + pads[r][k][RIGHT];
                let (a, b) = if turn.is_some() { (0.0, 0.0) } else { content_widths(content) };
                min[c.col] = min[c.col].max(a + extra);
                max[c.col] = max[c.col].max(b + extra);
            }
        }
        if no_widths {
            // Nothing said: as wide as the contents, if they fit.
            let (lo, hi): (f32, f32) = (min.iter().sum(), max.iter().sum());
            for (i, g) in grid.iter_mut().enumerate() {
                *g = if hi <= width {
                    max[i].max(6.0)
                } else if lo >= width {
                    min[i]
                } else {
                    min[i] + (max[i] - min[i]) * (width - lo) / (hi - lo)
                };
            }
        } else {
            let lack: f32 = grid.iter().zip(&min).map(|(g, m)| (m - g).max(0.0)).sum();
            if lack > 0.05 {
                let room: f32 = grid.iter().zip(&min).map(|(g, m)| (g - m).max(0.0)).sum();
                let give = if room > 0.0 { (lack / room).min(1.0) } else { 0.0 };
                for (g, m) in grid.iter_mut().zip(&min) {
                    *g = if *g < *m { *m } else { *g - (*g - m) * give };
                }
            }
        }
    }
    let mut x_of = vec![0.0; ncols + 1];
    for i in 0..ncols {
        x_of[i + 1] = x_of[i] + grid[i];
    }
    let full_width = x_of[ncols];

    // Row heights.
    let mut flows: Vec<Vec<Flow>> = Vec::with_capacity(nrows);
    for (r, row) in blocks.into_iter().enumerate() {
        let f = row.into_iter().enumerate().map(|(k, (content, turn))| {
            let c = &rows[r].2[k];
            let w = (x_of[c.col + c.span] - x_of[c.col] - pads[r][k][LEFT] - pads[r][k][RIGHT]).max(1.0);
            match turn {
                None => flow::fill(&content, w, doc.rules()),
                Some(t) => {
                    let h = rows[r].1.and_then(|p| p.child("trHeight")).and_then(|h| twips(h, "val")).unwrap_or(120.0);
                    let f = flow::fill(&content, h, doc.rules());
                    let (fw, fh) = (h, f.h);
                    let m = Matrix::translate(-fw / 2.0, -fh / 2.0).concat(&Matrix::rotate(t)).concat(&Matrix::translate(w / 2.0, fw / 2.0));
                    Flow { parts: vec![Part { top: 0.0, bottom: fw, draws: vec![Draw::group(m, f.into_draws(fw, fh))] }], h: fw, floats: Vec::new() }
                }
            }
        });
        flows.push(f.collect());
    }
    // Rows each merged cell covers.
    let covers = |r: usize, c: &CellInfo| -> usize {
        let mut n = 1;
        if c.merge == Merge::Start {
            while r + n < nrows && rows[r + n].2.iter().any(|d| d.col == c.col && d.merge == Merge::Goes) {
                n += 1;
            }
        }
        n
    };
    let mut heights: Vec<f32> = Vec::with_capacity(nrows);
    let mut exact = vec![false; nrows];
    for (r, (_, trp, cells)) in rows.iter().enumerate() {
        let rule = trp.and_then(|p| p.child("trHeight"));
        let given = rule.and_then(|h| twips(h, "val")).unwrap_or(0.0);
        exact[r] = rule.is_some_and(|h| h.attr("hRule") == Some("exact"));
        let mut h = given;
        if !exact[r] {
            for (k, c) in cells.iter().enumerate() {
                if covers(r, c) == 1 && c.merge != Merge::Goes {
                    h = h.max(flows[r][k].h + pads[r][k][TOP] + pads[r][k][BOTTOM]);
                }
            }
            // The line above takes its room.
            let line = sides[r].iter().filter_map(|s| s[TOP].1).map(|b| b.width).fold(0f32, f32::max);
            if given < h {
                h += line;
            }
        }
        heights.push(h.max(1.0));
    }
    for (r, row) in rows.iter().enumerate() {
        for (k, c) in row.2.iter().enumerate() {
            let n = covers(r, c);
            if n > 1 {
                let need = flows[r][k].h + pads[r][k][TOP] + pads[r][k][BOTTOM];
                let have: f32 = heights[r..r + n].iter().sum();
                if need > have {
                    let last = (r..r + n).rev().find(|i| !exact[*i]).unwrap_or(r + n - 1);
                    heights[last] += need - have;
                }
            }
        }
    }

    // Lines between cells, and the rows as drawn.
    let mut at: Vec<Vec<Option<usize>>> = vec![vec![None; ncols]; nrows];
    for (r, row) in rows.iter().enumerate() {
        for (k, c) in row.2.iter().enumerate() {
            at[r][c.col..c.col + c.span].fill(Some(k));
        }
    }
    let segment = |list: &mut Vec<(f32, f32, Border)>, a: f32, b: f32, l: Border| match list.last_mut() {
        Some(s) if s.1 == a && s.2 == l => s.1 = b,
        _ => list.push((a, b, l)),
    };
    let none: Side = (false, None);
    let rtl = on(pr.and_then(|p| p.child("bidiVisual")));
    let mut out: Vec<Row> = Vec::with_capacity(nrows);
    for (r, ((_, trp, cells), row_flows)) in rows.iter().zip(flows).enumerate() {
        let (mut top, mut bottom, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        for g in 0..ncols {
            let here = at[r][g].map(|k| (&cells[k], sides[r][k]));
            let above = if r > 0 { at[r - 1][g].map(|k| sides[r - 1][k][BOTTOM]) } else { None };
            let merged = here.is_some_and(|h| h.0.merge == Merge::Goes);
            let a = here.map_or(none, |h| h.1[TOP]);
            if let Some(b) = stronger(a, above.unwrap_or((false, if r > 0 && here.is_some() { a.1 } else { None }))).filter(|_| !merged) {
                segment(&mut top, x_of[g], x_of[g + 1], b);
            }
            if let Some(b) = here.and_then(|h| h.1[BOTTOM].1) {
                segment(&mut bottom, x_of[g], x_of[g + 1], b);
            }
        }
        for g in 0..=ncols {
            let l = if g > 0 { at[r][g - 1] } else { None };
            let n = if g < ncols { at[r][g] } else { None };
            if l == n {
                continue;
            }
            let a = l.map(|k| sides[r][k][RIGHT]);
            let b = n.map(|k| sides[r][k][LEFT]);
            let s = match (a, b) {
                (Some(a), Some(b)) => stronger(a, b),
                (Some(a), None) => a.1,
                (None, Some(b)) => b.1,
                _ => None,
            };
            if let Some(s) = s {
                lines.push((x_of[g], s));
            }
        }
        let keep = cells.iter().any(|c| c.el.elements().filter(|e| e.name() == "p").any(|p| on(p.at(&["pPr", "keepNext"]))));
        let made = cells
            .iter()
            .enumerate()
            .zip(row_flows)
            .map(|((k, c), f)| {
                let n = covers(r, c);
                let w = x_of[c.col + c.span] - x_of[c.col];
                Cell {
                    x: if rtl { full_width - x_of[c.col] - w } else { x_of[c.col] },
                    w,
                    pad: pads[r][k],
                    // Cells that go on have the colour of where they start.
                    shade: if c.merge == Merge::Goes { (0..r).rev().find_map(|q| rows[q].2.iter().position(|d| d.col == c.col && d.merge == Merge::Start).map(|i| shades[q][i])).flatten() } else { shades[r][k] },
                    fill: c.pr.and_then(|p| p.child("cellFill")).filter(|_| c.merge != Merge::Goes).and_then(|f| doc.fill(f, part)),
                    valign: match c.pr.and_then(|p| p.val("vAlign")).or_else(|| chain.iter().rev().find_map(|s| s.child("tcPr")?.val("vAlign"))) {
                        Some("center") => 0.5,
                        Some("bottom") => 1.0,
                        _ => 0.0,
                    },
                    flow: f,
                    full: (n > 1).then(|| heights[r..r + n].iter().sum()),
                }
            })
            .collect();
        if rtl {
            for s in top.iter_mut().chain(bottom.iter_mut()) {
                (s.0, s.1) = (full_width - s.1, full_width - s.0);
            }
            lines.iter_mut().for_each(|l: &mut (f32, Border)| l.0 = full_width - l.0);
        }
        out.push(Row { h: heights[r], cells: made, cant_split: on(trp.and_then(|p| p.child("cantSplit"))) || exact[r], keep_next: keep, top, bottom, sides: lines });
    }
    let headers = rows.iter().take_while(|r| on(r.1.and_then(|p| p.child("tblHeader")))).count();

    let indent = pr.and_then(|p| p.child("tblInd")).or_else(|| style_pr("tblInd")).and_then(|i| twips(i, "w")).unwrap_or(0.0);
    let align = match pr.and_then(|p| p.val("jc")).or_else(|| style_pr("jc").and_then(|j| j.attr("val"))) {
        Some("center") => Some(0.5),
        Some("right" | "end") => Some(1.0),
        _ if rtl => Some(1.0),
        _ => None,
    };
    let x = indent - if doc.modern { 0.0 } else { pad[LEFT] };
    let mut t = Table { x, align, width: full_width, rows: out, headers: if headers < nrows { headers } else { 0 }, float: None };
    if let Some(p) = pr.and_then(|p| p.child("tblpPr")) {
        (t.x, t.align) = (0.0, None);
        let f = flow::fill(&[Block::Table(Box::new(t))], full_width, doc.rules());
        let h = f.h;
        let rel = |n: &str, d: Rel| match p.attr(n) {
            Some("page") => Rel::Page,
            Some("margin") => Rel::Margin,
            Some("text") => d,
            _ => d,
        };
        let spec = |n: &str, v: &str| match p.attr(n) {
            Some("center") => Place::Align(0.5),
            Some("right" | "bottom" | "outside") => Place::Align(1.0),
            Some("left" | "top" | "inside") => Place::Align(0.0),
            _ => Place::Offset(twips(p, v).unwrap_or(0.0)),
        };
        let dist = |n: &str| twips(p, n).unwrap_or(0.0);
        let a = Anchor {
            mark: u32::MAX,
            w: full_width,
            h,
            draws: Arc::new(f.into_draws(full_width, h)),
            across: (rel("horzAnchor", Rel::Column), spec("tblpXSpec", "tblpX")),
            down: (rel("vertAnchor", Rel::Paragraph), spec("tblpYSpec", "tblpY")),
            wrap: Wrap::Square,
            dist: [dist("topFromText"), dist("rightFromText"), dist("bottomFromText"), dist("leftFromText")],
            behind: false,
            z: 0,
        };
        t = Table { x: 0.0, align: None, width: full_width, rows: Vec::new(), headers: 0, float: Some(Arc::new(a)) };
    }
    Some(t)
}

/// Whether a table's width goes over the sum of its columns.
fn style_width_rules(pr: Option<El>) -> bool {
    pr.and_then(|p| p.child("tblW")).is_some_and(|w| w.attr("type") == Some("pct"))
}

fn table_rows<'a>(e: El<'a>) -> Vec<El<'a>> {
    let mut v = Vec::new();
    for k in e.content() {
        match k.name() {
            "tr" => v.push(k),
            "sdt" => v.extend(k.child("sdtContent").map(table_rows).unwrap_or_default()),
            "ins" | "moveTo" | "customXml" => v.extend(table_rows(k)),
            _ => {}
        }
    }
    v
}

fn row_cells<'a>(e: El<'a>) -> Vec<El<'a>> {
    let mut v = Vec::new();
    for k in e.content() {
        match k.name() {
            "tc" => v.push(k),
            "sdt" => v.extend(k.child("sdtContent").map(row_cells).unwrap_or_default()),
            "customXml" => v.extend(row_cells(k)),
            _ => {}
        }
    }
    v
}

/// Widest word and widest line in some blocks.
fn content_widths(blocks: &[Block]) -> (f32, f32) {
    let (mut min, mut max) = (0f32, 0f32);
    for b in blocks {
        let (a, z) = match b {
            Block::Para(p) => {
                let (a, z) = p.shaped.widths();
                let i = p.ls.left + p.ls.right;
                (a + i.max(0.0), z + i + p.ls.first.max(0.0))
            }
            Block::Table(t) => (t.width, t.width),
            Block::SectionEnd(_) => continue,
        };
        min = min.max(a);
        max = max.max(z);
    }
    (min, max + 0.1)
}
