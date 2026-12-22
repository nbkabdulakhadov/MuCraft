//! Texts, as Word documents.

use super::super::dom::El;
use super::super::package::Package;
use super::super::word::{Cell, Chars, Float, Frame, Para, Row, Section, Spot, TabStop, Table, Word};
use super::inline::{is_shape, level_of, walk, Label, Lists, Sink};
use super::shapes::{self, Style, Target};
use super::{attr_in, border, color, get2, inner, len, percent, prop, Chain, Odf, Scope};
use std::collections::HashMap;

pub struct Writer<'r, 'a> {
    o: &'r Odf<'a>,
    w: Word,
    scope: Scope,
    lists: Lists,
    images: HashMap<String, Option<u32>>,
    links: HashMap<String, String>,
    /// The section that is being written, the page it is on, and whether
    /// anything is in it.
    section: Section,
    master: Option<El<'a>>,
    started: bool,
    /// Pages made of master pages, with their headers.
    pages: HashMap<String, Section>,
    /// Width of the text.
    width: f32,
    /// How deep in tables, boxes and notes the text is.
    nest: u32,
    /// The formatting that text in drawn shapes starts from.
    base: Option<(Chars, Chain<'a>)>,
    /// Put before the next paragraph.
    break_page: bool,
    mark: Option<bool>,
    /// Characters that are already shown as a drop capital.
    skip: usize,
    hide: bool,
    /// Shapes that wait for a paragraph, with the page they are on.
    waiting: Vec<(El<'a>, u32)>,
    page: u32,
    /// Tracked changes by their names: whether text is gone, who did it and
    /// what is gone.
    regions: HashMap<&'a str, (bool, String, El<'a>)>,
    /// The change that the text is in.
    change: Option<(bool, String)>,
    /// Space between paragraphs is the larger one of both.
    merge_space: bool,
    after: f32,
    /// Tab stops are measured from the paragraph's indent.
    tabs_from_indent: bool,
}

pub fn read<'a>(o: &Odf<'a>, body: El<'a>, info: (String, String)) -> Package {
    let settings = o.files.get("settings.xml").map(|s| String::from_utf8_lossy(&s).into_owned()).unwrap_or_default();
    let set = |name: &str, usual: bool| settings.split(&format!(":name=\"{name}\"")[..]).nth(1).and_then(|t| t.split('<').next()).map_or(usual, |v| v.ends_with("true"));
    let mut t = Writer {
        o,
        w: Word::new(),
        scope: 0,
        lists: Lists::default(),
        images: HashMap::new(),
        links: HashMap::new(),
        section: Section { width: 595.3, height: 841.9, margin: [56.7; 4], ..Section::default() },
        master: None,
        started: false,
        pages: HashMap::new(),
        width: 481.9,
        nest: 0,
        base: None,
        break_page: false,
        mark: None,
        skip: 0,
        hide: false,
        waiting: Vec::new(),
        page: 1,
        regions: HashMap::new(),
        change: None,
        merge_space: !set("AddParaTableSpacing", true),
        after: 0.0,
        tabs_from_indent: set("TabsRelativeToIndent", true),
    };
    (t.w.title, t.w.author) = info;
    t.w.fonts = o.font_kinds();
    t.w.tab = o.tab;
    t.w.even_odd = o.masters.iter().any(|m| m.child("header-left").or(m.child("footer-left")).is_some_and(|h| h.attr("display") != Some("false")));
    // The page of the text's start: that of its first paragraph, or the
    // usual one.
    let first = first_block(body).and_then(|e| t.master_of(e)).or_else(|| o.master("Standard")).or(o.masters.first().copied());
    if let Some(m) = first {
        t.turn_to(m, None);
    }
    if o.asked.tracked {
        for r in body.elements().filter(|e| e.name() == "tracked-changes").flat_map(|e| e.elements()) {
            let (Some(id), Some(k)) = (r.attr("id"), r.elements().find(|k| matches!(k.name(), "insertion" | "deletion"))) else { continue };
            let by = k.child("change-info").map(|i| o.comment(i).author).unwrap_or_default();
            t.regions.insert(id, (k.name() == "deletion", by, k));
        }
    }
    t.blocks(body);
    t.page = u32::MAX;
    t.place_waiting();
    let s = t.section.clone();
    t.w.finish(&s)
}

/// The first element with text.
fn first_block(e: El) -> Option<El> {
    e.elements().find_map(|c| match c.name() {
        "p" | "h" | "table" => Some(c),
        "list" | "ordered-list" | "unordered-list" | "list-item" | "section" | "index-body" | "table-of-content" | "index-title" => first_block(c),
        _ => None,
    })
}

impl<'a> Writer<'_, 'a> {
    /// The master page that a paragraph or a table asks for.
    fn master_of(&self, e: El<'a>) -> Option<El<'a>> {
        let family = if e.name() == "table" { "table" } else { "paragraph" };
        let c = self.o.chain(self.scope, family, e.attr("style-name")?);
        let name = c.iter().find_map(|s| s.attr("master-page-name")).filter(|n| !n.is_empty())?;
        self.o.master(name)
    }

    /// Goes to a page of another kind.
    fn turn_to(&mut self, m: El<'a>, number: Option<i32>) {
        let mut s = self.page_of(m);
        if let Some(n) = number {
            s.first_number = Some(n);
        }
        if self.started {
            let last = std::mem::replace(&mut self.section, s);
            self.w.section(&last);
            self.page += 1;
            self.after = 0.0;
        } else {
            self.section = s;
        }
        self.master = Some(m);
        self.width = (self.section.width - self.section.margin[1] - self.section.margin[3]).max(20.0);
    }

    fn page_of(&mut self, m: El<'a>) -> Section {
        let name = m.attr("name").unwrap_or("").to_string();
        if let Some(s) = self.pages.get(&name) {
            return s.clone();
        }
        // While headers are read, this page is known without them.
        let mut s = Section { width: 595.3, height: 841.9, margin: [56.7; 4], ..Section::default() };
        let layout = self.o.layout(m);
        let chain: Vec<El> = layout.into_iter().collect();
        let size = |n: &str| prop(&chain, "page-layout-properties", n).and_then(len);
        s.width = size("page-width").filter(|v| *v > 20.0).unwrap_or(s.width).min(4000.0);
        s.height = size("page-height").filter(|v| *v > 20.0).unwrap_or(s.height).min(4000.0);
        for (i, n) in ["margin-top", "margin-right", "margin-bottom", "margin-left"].into_iter().enumerate() {
            s.margin[i] = get2(&chain, "page-layout-properties", n, "margin").and_then(len).unwrap_or(0.0).clamp(0.0, 2000.0);
            let edge = ["border-top", "border-right", "border-bottom", "border-left"][i];
            let pad = ["padding-top", "padding-right", "padding-bottom", "padding-left"][i];
            if let Some(b) = get2(&chain, "page-layout-properties", edge, "border").and_then(border) {
                s.borders[i] = Some(super::super::word::Line { space: s.margin[i], ..b });
                s.margin[i] += get2(&chain, "page-layout-properties", pad, "padding").and_then(len).unwrap_or(0.0);
            }
        }
        if self.w.back.is_none() {
            self.w.back = prop(&chain, "page-layout-properties", "background-color").and_then(color);
        }
        (s.header, s.footer) = (s.margin[0], s.margin[2]);
        s.number_format = number_format(prop(&chain, "page-layout-properties", "num-format").unwrap_or("1"));
        s.first_number = prop(&chain, "page-layout-properties", "first-page-number").and_then(|v| v.parse().ok());
        self.pages.insert(name.clone(), s.clone());
        let shown = |e: Option<El<'a>>| e.filter(|h| h.attr("display") != Some("false"));
        let text_width = (s.width - s.margin[1] - s.margin[3]).max(20.0);
        for (i, (tag, left, first)) in [("header", "header-left", "header-first"), ("footer", "footer-left", "footer-first")].into_iter().enumerate() {
            let Some(h) = shown(m.child(tag)) else { continue };
            let props: Vec<El> = layout.and_then(|l| l.child(["header-style", "footer-style"][i])).into_iter().collect();
            let size = |n: &str| prop(&props, "header-footer-properties", n).and_then(len);
            // The height holds the space to the text, and at least a line.
            let room = size("min-height").or(size("height")).unwrap_or(0.0).max(size(["margin-bottom", "margin-top"][i]).unwrap_or(0.0) + 13.8);
            s.margin[2 * i] += room.clamp(0.0, 1500.0);
            let keep = self.width;
            self.width = text_width;
            let usual = self.story(h);
            let usual = self.w.header(&usual, i == 1);
            let other = |me: &mut Self, n: &str| {
                let e = shown(m.child(n))?;
                let t = me.story(e);
                Some(me.w.header(&t, i == 1))
            };
            let (even, one) = (other(self, left), other(self, first));
            self.width = keep;
            let set = [one.or(Some(usual)), even.or(Some(usual)), Some(usual)];
            if one.is_some() {
                s.title = true;
            }
            if i == 0 { s.headers = set } else { s.footers = set }
        }
        // A page that another kind follows: the first page of a section.
        if let Some(next) = m.attr("next-style-name").filter(|n| *n != name && !n.is_empty()).and_then(|n| self.o.master(n)) {
            let n = self.page_of(next);
            let same = (n.width - s.width).abs() < 1.0 && (n.height - s.height).abs() < 1.0;
            if same && n.width > 0.0 {
                let (h, f) = (s.headers[2], s.footers[2]);
                let blank = |me: &mut Self, id: Option<u32>, foot: bool, other: Option<u32>| id.or_else(|| other.map(|_| me.w.header("<p/>", foot)));
                let (h, f) = (blank(self, h, false, n.headers[2]), blank(self, f, true, n.footers[2]));
                s.headers = [h, n.headers[1], n.headers[2]];
                s.footers = [f, n.footers[1], n.footers[2]];
                s.title = true;
                for i in 0..4 {
                    s.margin[i] = if i % 2 == 1 { n.margin[i] } else { s.margin[i].max(n.margin[i]).min(n.margin[i] + 1.0) };
                }
            }
        }
        (s.columns, s.col_line) = columns(inner(&chain, "page-layout-properties", "columns"), text_width);
        self.pages.insert(name, s.clone());
        s
    }

    /// The paragraphs of a header, footer or the like.
    fn story(&mut self, e: El<'a>) -> String {
        let scope = std::mem::replace(&mut self.scope, 1);
        let (hidden, after, waiting) = (self.break_page, self.after, std::mem::take(&mut self.waiting));
        self.nest += 1;
        self.w.open();
        self.blocks(e);
        self.place_waiting();
        self.nest -= 1;
        self.scope = scope;
        (self.break_page, self.after, self.waiting) = (hidden, after, waiting);
        self.w.close()
    }

    pub fn blocks(&mut self, e: El<'a>) {
        for c in e.elements() {
            self.block(c);
        }
    }

    fn block(&mut self, c: El<'a>) {
        match c.name() {
            "p" | "h" => self.para(c, None),
            "list" | "ordered-list" | "unordered-list" => self.list(c, None, 1),
            "numbered-paragraph" => {
                let depth = c.num::<usize>("level").unwrap_or(1).clamp(1, 10);
                let style = c.attr("style-name").and_then(|n| self.o.list(self.scope, n));
                self.lists.item(c, style, depth);
                for p in c.elements().filter(|p| matches!(p.name(), "p" | "h")) {
                    let l = style.map(|s| (s, depth, Some(self.lists.label(s, depth))));
                    self.para(p, l);
                }
            }
            "table" => self.table(c),
            "section" => self.part(c),
            "table-of-content" | "alphabetical-index" | "illustration-index" | "table-index" | "object-index" | "user-index" | "bibliography" | "index-body" | "index-title" | "header" | "footer" | "deletion" | "a" => {
                if c.name() == "a" {
                    return self.waiting.push((c, 0));
                }
                self.blocks(c)
            }
            n if is_shape(n) => {
                let page = if c.attr("anchor-type") == Some("page") { c.num::<u32>("anchor-page-number").unwrap_or(1) } else { 0 };
                self.waiting.push((c, page));
            }
            "change" | "change-start" | "change-end" => {
                if let Some(gone) = self.changes(c) {
                    let before = self.change.replace((true, gone.0));
                    self.blocks(gone.1);
                    self.change = before;
                }
            }
            _ => {}
        }
    }

    /// Goes on after a mark of tracked changes; returns what is gone there,
    /// and by whom.
    fn changes(&mut self, e: El<'a>) -> Option<(String, El<'a>)> {
        let id = e.attr("change-id").unwrap_or("");
        match e.name() {
            "change-start" => self.change = self.regions.get(id).filter(|r| !r.0).map(|r| (false, r.1.clone())),
            "change-end" => self.change = None,
            _ if self.regions.get(id).is_some_and(|r| r.0) => return self.regions.remove(id).map(|r| (r.1, r.2)),
            _ => {}
        }
        None
    }

    /// `text:section`, perhaps with columns of its own.
    fn part(&mut self, e: El<'a>) {
        if e.attr("display") == Some("none") || e.attr("display") == Some("condition") && e.attr("is-hidden") != Some("false") {
            return;
        }
        let chain = self.o.chain(self.scope, "section", e.attr("style-name").unwrap_or(""));
        let (cols, line) = columns(inner(&chain, "section-properties", "columns"), self.width);
        if cols.len() < 2 || self.nest > 0 {
            return self.blocks(e);
        }
        let page = self.section.clone();
        if self.started {
            self.w.section(&page);
        }
        let width = self.width;
        self.section = Section { columns: cols.clone(), col_line: line, start: if self.started { "continuous" } else { page.start }, first_number: if self.started { None } else { page.first_number }, ..page.clone() };
        self.width = cols.iter().map(|c| c.0).fold(f32::MAX, f32::min).max(10.0);
        self.started = false;
        self.blocks(e);
        self.width = width;
        // The text may have gone to pages of another kind.
        let now = self.section.clone();
        self.w.section(&now);
        self.section = Section { columns: page.columns, col_line: page.col_line, start: "continuous", first_number: None, ..now };
        self.started = false;
    }

    fn list(&mut self, e: El<'a>, outer: Option<El<'a>>, depth: usize) {
        if depth > 30 {
            return;
        }
        let style = e.attr("style-name").and_then(|n| self.o.list(self.scope, n)).or(outer);
        self.lists.open(e, style, depth);
        for i in e.elements() {
            let mut bare = match i.name() {
                "list-item" => {
                    self.lists.item(i, style, depth);
                    false
                }
                "list-header" => true,
                _ => continue,
            };
            for c in i.elements() {
                match c.name() {
                    "p" | "h" => {
                        let l = style.map(|s| (s, depth, (!bare).then(|| self.lists.label(s, depth))));
                        bare = true;
                        self.para(c, l);
                    }
                    "list" | "ordered-list" | "unordered-list" => self.list(c, style, depth + 1),
                    _ => self.block(c),
                }
            }
        }
        self.lists.close(e, depth);
    }

    /// A paragraph; in a list, with its style, level and label.
    fn para(&mut self, e: El<'a>, item: Option<(El<'a>, usize, Option<Label>)>) {
        let o = self.o;
        let name = e.attr("style-name").unwrap_or("Standard");
        let chain = o.chain(self.scope, "paragraph", name);
        if self.nest == 0 {
            if let Some(m) = self.master_of(e) {
                let number = prop(&chain, "paragraph-properties", "page-number").and_then(|n| n.parse().ok());
                if self.started || number.is_some() && number != Some(0) {
                    self.turn_to(m, number.filter(|n| *n > 0));
                }
            }
        }
        let (mut p, c) = match &self.base {
            Some((c, base)) => {
                let own: Vec<El> = chain.iter().filter(|s| s.name() != "default-style").copied().collect();
                let all: Vec<El> = own.iter().chain(base.iter()).copied().collect();
                (o.para(&all), o.chars(c, &own))
            }
            None => (o.para(&chain), (*o.para_chars(self.scope, name)).clone()),
        };
        if self.tabs_from_indent {
            let left = p.left;
            p.tabs.iter_mut().for_each(|t| t.at += left);
        }
        // Automatic styles count as the ones they come from.
        p.style = chain.first().and_then(|s| s.attr("parent-style-name").filter(|_| !o.is_common("paragraph", name))).unwrap_or(name).to_string();
        if e.name() == "h" {
            p.outline = e.num::<u8>("outline-level").or(e.num("level")).unwrap_or(1).clamp(1, 9);
        }
        let mut label = None;
        match item {
            Some((style, depth, l)) => {
                let place = l.clone().unwrap_or_else(|| self.lists.label(style, depth));
                indent(&mut p, &chain, &place);
                label = l.map(|l| (l, level_of(style, depth)));
            }
            None if e.name() == "h" && e.attr("is-list-header") != Some("true") && chain.iter().find_map(|s| s.attr("list-style-name")) != Some("") => {
                if let Some(s) = o.outline {
                    if let Some(l) = self.lists.heading(s, p.outline as usize, e) {
                        indent(&mut p, &chain, &l);
                        label = Some((l, level_of(s, p.outline as usize)));
                    }
                }
            }
            None => {}
        }
        if self.merge_space {
            p.before = (p.before - self.after).max(0.0);
        }
        self.after = p.after;
        let at_start = !self.started && self.nest == 0;
        if std::mem::take(&mut self.break_page) {
            p.page_break_before = true;
        }
        if p.page_break_before {
            if at_start || self.nest > 0 && self.scope == 1 {
                p.page_break_before = false;
            } else if self.nest == 0 {
                self.page += 1;
            }
        }
        if prop(&chain, "paragraph-properties", "break-before") == Some("column") {
            self.w.break_to("column");
        }
        self.started |= self.nest == 0;
        self.drop_cap(e, &chain, &p, &c);
        self.place_waiting();
        if let Some(end) = self.mark.take() {
            self.w.note_mark(&c, end);
            self.w.text(&c, if p.first < 0.0 { "\t" } else { " " });
        }
        if let Some((l, level)) = label {
            self.label(&l, level, &c, &mut p);
        }
        let mut space = true;
        let scope = self.scope;
        self.hide = false;
        walk(o, scope, e, &c, &mut space, self);
        self.skip = 0;
        if std::mem::take(&mut self.hide) {
            self.w.take_runs();
            return;
        }
        self.w.para(&p, &c);
        match prop(&chain, "paragraph-properties", "break-after") {
            Some("page") => self.break_page = true,
            Some("column") => self.w.break_to("column"),
            _ => {}
        }
    }

    fn label(&mut self, l: &Label, level: Option<El<'a>>, c: &Chars, p: &mut Para) {
        if l.text.is_empty() {
            return;
        }
        let mut f = Chars { underline: "", strike: false, double_strike: false, ..c.clone() };
        if let Some(e) = level {
            if let Some(s) = e.attr("style-name") {
                f = self.o.chars(&f, &self.o.chain(self.scope, "text", s));
            }
            if l.bullet {
                (f.bold, f.italic) = (false, false);
            }
            for t in e.elements().filter(|t| matches!(t.name(), "text-properties" | "properties")) {
                self.o.text_props(&mut f, t);
            }
        }
        let t = if l.bullet { symbols(&l.text) } else { l.text.clone() };
        self.w.text(&f, &t);
        if l.follow == "\t" {
            // A label without room before the text goes to the next stop.
            if let Some(t) = l.tab.filter(|t| *t > p.left + p.first) {
                p.tabs.push(TabStop { at: t, align: "left", leader: "" });
                p.tabs.sort_by(|a, b| a.at.total_cmp(&b.at));
            }
        }
        if !l.follow.is_empty() {
            self.w.text(c, l.follow);
        }
    }

    /// The large letters that some paragraphs start with.
    fn drop_cap(&mut self, e: El<'a>, chain: &[El<'a>], p: &Para, c: &Chars) {
        let Some(d) = inner(chain, "paragraph-properties", "drop-cap") else { return };
        let lines = d.num::<u32>("lines").unwrap_or(1);
        if lines < 2 {
            return;
        }
        let text = e.text();
        let text = text.trim_start();
        let n = match d.attr("length") {
            Some("word") => text.split_whitespace().next().map_or(0, |w| w.chars().count()),
            l => l.and_then(|l| l.parse().ok()).unwrap_or(1),
        };
        let first: String = text.chars().take(n).collect();
        if first.trim().is_empty() {
            return;
        }
        let mut big = c.clone();
        if let Some(s) = d.attr("style-name") {
            big = self.o.chars(&big, &self.o.chain(self.scope, "text", s));
        }
        // Capitals are about 0.7 of the size, lines 1.17.
        let height = lines as f32 * c.size * 1.17;
        big.size = (height - 0.25 * c.size) / 0.72;
        self.w.text(&big, &first);
        let gap = d.attr("distance").and_then(len).unwrap_or(0.0);
        let frame = Frame { drop: "drop", dist: (gap, 0.0), h: height, ..Frame::default() };
        self.w.para(&Para { frame: Some(frame), line: super::super::word::LineHeight::Exactly(height), before: p.before, left: p.left, ..Para::default() }, &big);
        self.skip = n;
    }

    fn table(&mut self, e: El<'a>) {
        if self.nest > 40 {
            return;
        }
        let o = self.o;
        let chain = o.chain(self.scope, "table", e.attr("style-name").unwrap_or(""));
        if self.nest == 0 {
            if let Some(m) = self.master_of(e).filter(|_| self.started) {
                self.turn_to(m, None);
            }
        }
        let get = |n: &str| prop(&chain, "table-properties", n);
        if get("break-before") == Some("page") && self.started {
            self.break_page = true;
        }
        let mut grid: Vec<(f32, bool)> = Vec::new();
        let mut rows: Vec<(El<'a>, bool)> = Vec::new();
        let mut cols = 0;
        gather(e, false, &mut |c, head| {
            if c.name() == "table-row" {
                for _ in 0..c.num::<usize>("number-rows-repeated").unwrap_or(1).clamp(1, 1000) {
                    if rows.len() < 100_000 {
                        rows.push((c, head));
                    }
                }
            } else {
                let s = o.chain(self.scope, "table-column", c.attr("style-name").unwrap_or(""));
                let w = prop(&s, "table-column-properties", "column-width").and_then(len).map(|w| (w, false));
                let r = prop(&s, "table-column-properties", "rel-column-width").and_then(|r| r.trim_end_matches('*').parse().ok()).map(|w| (w, true));
                for _ in 0..c.num::<usize>("number-columns-repeated").unwrap_or(1).clamp(1, 500) {
                    if grid.len() < 1000 {
                        grid.push(w.or(r).unwrap_or((0.0, true)));
                    }
                }
                cols += 1;
            }
        });
        if grid.is_empty() {
            grid.push((1.0, true));
        }
        let side = |n: &str| get2(&chain, "table-properties", n, "margin").and_then(len).unwrap_or(0.0);
        let (left, right) = (side("margin-left"), side("margin-right"));
        let align = get("align").unwrap_or("margins");
        let room = (self.width - left - right).max(10.0);
        let set = get("rel-width").and_then(percent).map(|k| k * self.width).or_else(|| get("width").and_then(len));
        let known: f32 = grid.iter().filter(|g| !g.1).map(|g| g.0).sum();
        let total = if align == "margins" { room } else { set.unwrap_or(if known > 0.0 { known } else { room }) };
        let shares: f32 = grid.iter().filter(|g| g.1).map(|g| g.0.max(1.0)).sum();
        let mut grid: Vec<f32> = grid.iter().map(|g| if g.1 { g.0.max(1.0) / shares * (total - known).max(10.0) } else { g.0 }).collect();
        // Widths that do not add up to the table's are shares of it.
        let sum: f32 = grid.iter().sum();
        if sum > 0.0 && (sum - total).abs() > 1.0 {
            grid.iter_mut().for_each(|g| *g *= total / sum);
        }
        let mut t = Table { grid: grid.clone(), indent: if align == "center" || align == "right" { 0.0 } else { left }, align: match align {
            "center" => "center",
            "right" => "right",
            _ => "",
        }, rtl: get("writing-mode").is_some_and(|w| w.starts_with("rl")), ..Table::default() };
        let back = get("background-color").and_then(color);
        // Cells that go on over rows: how many more, and what they are like.
        let mut open: HashMap<usize, (usize, Cell)> = HashMap::new();
        let keep = (self.width, self.lists.outline);
        for (r, head) in rows {
            let rs = o.chain(self.scope, "table-row", r.attr("style-name").unwrap_or(""));
            let rget = |n: &str| prop(&rs, "table-row-properties", n);
            let rback = rget("background-color").and_then(color).or(back);
            let mut row = Row { height: rget("row-height").and_then(len).map(|h| (h, true)).or_else(|| rget("min-row-height").and_then(len).map(|h| (h, false))), header: head, cant_split: rget("keep-together") == Some("always"), cells: Vec::new() };
            let (mut col, mut covered) = (0, 0);
            for c in r.elements() {
                let times = c.num::<usize>("number-columns-repeated").unwrap_or(1).clamp(1, 500);
                for _ in 0..times {
                    if col >= grid.len() {
                        break;
                    }
                    match c.name() {
                        "covered-table-cell" => {
                            if covered > 0 {
                                covered -= 1;
                            } else if let Some((n, like)) = open.get_mut(&col).filter(|o| o.0 > 0) {
                                *n -= 1;
                                covered = like.span.max(1) - 1;
                                row.cells.push(Cell { merge: Some(false), ..like.clone() });
                            } else {
                                row.cells.push(Cell { width: grid[col], span: 1, ..Cell::default() });
                            }
                            col += 1;
                        }
                        "table-cell" => {
                            let span = c.num::<usize>("number-columns-spanned").unwrap_or(1).clamp(1, grid.len() - col);
                            let down = c.num::<usize>("number-rows-spanned").unwrap_or(1).max(1);
                            let width: f32 = grid[col..col + span].iter().sum();
                            let mut cell = self.cell(c, width, rback);
                            cell.span = span;
                            if down > 1 {
                                cell.merge = Some(true);
                                open.insert(col, (down - 1, Cell { content: String::new(), ..cell.clone() }));
                            }
                            row.cells.push(cell);
                            covered = span - 1;
                            col += 1;
                        }
                        _ => break,
                    }
                }
            }
            t.rows.push(row);
        }
        self.width = keep.0;
        self.place_waiting();
        self.w.table(&t);
        self.started |= self.nest == 0;
        self.after = 0.0;
        if get("break-after") == Some("page") {
            self.break_page = true;
        }
    }

    fn cell(&mut self, c: El<'a>, width: f32, back: Option<[u8; 3]>) -> Cell {
        let chain = self.o.chain(self.scope, "table-cell", c.attr("style-name").unwrap_or(""));
        let get = |n: &str, all: &str| get2(&chain, "table-cell-properties", n, all);
        let mut out = Cell { width, shade: get("background-color", "background-color").and_then(color).or(back), ..Cell::default() };
        let mut pad = [0.0; 4];
        for i in 0..4 {
            out.borders[i] = get(["border-top", "border-right", "border-bottom", "border-left"][i], "border").and_then(border);
            pad[i] = get(["padding-top", "padding-right", "padding-bottom", "padding-left"][i], "padding").and_then(len).unwrap_or(0.0).clamp(0.0, 500.0);
        }
        out.valign = match get("vertical-align", "vertical-align") {
            Some("middle") => "center",
            Some("bottom") => "bottom",
            _ => "",
        };
        out.turn = match get("writing-mode", "writing-mode") {
            Some("bt-lr") => "btLr",
            Some("tb-rl" | "tb-rl90") => "tbRl",
            _ => "",
        };
        // A table that fills the cell divides it.
        let inner = c.elements().filter(|t| t.name() == "table" && t.attr("is-sub-table") == Some("true")).count() > 0;
        if inner {
            pad = [0.0; 4];
        }
        out.pad = Some(pad);
        self.width = (width - pad[1] - pad[3]).max(5.0);
        self.nest += 1;
        self.w.open();
        let after = self.after;
        self.after = 0.0;
        self.blocks(c);
        self.after = after;
        self.nest -= 1;
        out.content = self.w.close();
        if inner || out.content.ends_with("</tbl>") {
            // Cells end with a paragraph.
            out.content.push_str("<p><pPr><spacing before=\"0\" after=\"0\" line=\"2\" lineRule=\"exact\"/><rPr><sz val=\"2\"/></rPr></pPr></p>");
        }
        out
    }

    /// Puts the shapes that came before any paragraph into this one.
    fn place_waiting(&mut self) {
        if self.waiting.is_empty() {
            return;
        }
        let page = self.page;
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting).into_iter().partition(|w| w.1 <= page);
        self.waiting = later;
        for (e, _) in now {
            self.shape(e, &Chars::default());
        }
    }

    fn shape(&mut self, e: El<'a>, c: &Chars) {
        let o = self.o;
        if e.name() == "a" {
            for k in e.elements().filter(|k| is_shape(k.name())) {
                let to = e.attr_text("href").unwrap_or_default().into_owned();
                let inline = k.attr("anchor-type") == Some("as-char");
                if inline && !to.is_empty() {
                    self.w.link(&to);
                }
                self.shape(k, c);
                if inline && !to.is_empty() {
                    self.w.end_link();
                }
            }
            return;
        }
        let style = Style::of(o, self.scope, e);
        let mut p = shapes::place(e);
        let framed = e.name() == "frame";
        for (n, v, of) in [("rel-width", &mut p.w, self.width), ("rel-height", &mut p.h, self.section.height - self.section.margin[0] - self.section.margin[2])] {
            if let Some(k) = e.attr(n).and_then(percent) {
                *v = (k * of).max(1.0);
            }
        }
        if framed && p.w <= 0.0 {
            p.w = self.width;
        }
        let inline = e.attr("anchor-type") == Some("as-char");
        if framed {
            if let Some(m) = e.child("object").and_then(|x| super::math::of_object(o, x, c)).filter(|_| inline) {
                self.w.raw(&m);
                return;
            }
        }
        let mut s = String::new();
        let grow = framed && e.child("text-box").is_some_and(|t| t.attr("min-height").is_some() || e.attr("height").is_none());
        let at = (p.x, p.y);
        (p.x, p.y) = (0.0, 0.0);
        if framed {
            // Space inside borders is part of the frame.
            p.h = p.h.max(1.0);
        }
        let origin = (p.w.max(0.01), p.h.max(0.01));
        shapes::draw_at(o, self.scope, e, p, self, 0, &mut s);
        if s.is_empty() {
            return;
        }
        if grow {
            s = s.replacen("</bodyPr></wsp>", "<spAutoFit/></bodyPr></wsp>", 1);
        }
        if inline {
            return self.w.inline(origin.0, origin.1, &s);
        }
        let page = e.attr("anchor-type") == Some("page");
        let margin = |n: &str| get2(&style.chain, "graphic-properties", n, "margin").and_then(len).unwrap_or(0.0).clamp(0.0, 1000.0);
        let rel = style.get("horizontal-rel").unwrap_or(if page { "page" } else { "paragraph" });
        let across = match rel {
            "page" | "page-start" => "page",
            "page-content" => "margin",
            "page-start-margin" => "leftMargin",
            "page-end-margin" => "rightMargin",
            "char" => "character",
            _ => if page { "page" } else { "column" },
        };
        let across = match style.get("horizontal-pos") {
            Some("left") => (across, Spot::Align("left")),
            Some("center") => (across, Spot::Align("center")),
            Some("right") => (across, Spot::Align("right")),
            Some("inside") => (across, Spot::Align("inside")),
            Some("outside") => (across, Spot::Align("outside")),
            _ => (across, Spot::At(at.0)),
        };
        let rel = style.get("vertical-rel").unwrap_or(if page { "page" } else { "paragraph" });
        let from = match rel {
            "page" => "page",
            "page-content" => "margin",
            "line" => "line",
            _ => if page { "page" } else { "paragraph" },
        };
        let down = match style.get("vertical-pos") {
            // Only pages have heights that are known.
            Some("top") if from == "paragraph" => (from, Spot::At(0.0)),
            Some("top") => (from, Spot::Align("top")),
            Some("middle") if from != "paragraph" => (from, Spot::Align("center")),
            Some("bottom") if from != "paragraph" => (from, Spot::Align("bottom")),
            Some("below") => (from, Spot::At(c.size * 1.2)),
            _ => (from, Spot::At(at.1)),
        };
        let wrap = match style.get("wrap") {
            Some("none") => "TopAndBottom",
            Some("run-through") => "None",
            Some(_) => "Square",
            None => if framed { "Square" } else { "None" },
        };
        let f = Float {
            across,
            down,
            wrap,
            dist: [margin("margin-top"), margin("margin-right"), margin("margin-bottom"), margin("margin-left")],
            behind: style.get("run-through") == Some("background") && wrap == "None",
            z: e.num::<u32>("z-index").unwrap_or(1),
        };
        self.w.float(origin.0, origin.1, &f, &s);
    }
}

/// Puts a paragraph where its list has it, unless it says better.
pub fn indent(p: &mut Para, chain: &[El], l: &Label) {
    if l.adds {
        p.left += l.left;
        p.first += l.first;
        return;
    }
    let mut own = (false, false);
    for (i, s) in chain.iter().enumerate() {
        let has = |n: &str| attr_in(*s, "paragraph-properties", n).is_some();
        // Indents beside the list count, those of styles it hides do not.
        let lists = s.attr("list-style-name").is_some_and(|n| !n.is_empty());
        if lists || i == 0 {
            own.0 |= has("margin-left") || has("margin");
            own.1 |= has("text-indent");
        }
        if lists {
            break;
        }
    }
    if !own.0 {
        p.left = l.left;
    }
    if !own.1 {
        p.first = l.first;
    }
}

/// Bullets of the symbol fonts of OpenOffice, which have places of their
/// own for some.
pub fn symbols(t: &str) -> String {
    t.chars()
        .map(|c| match c as u32 {
            0xE00A => '■',
            0xE00C => '◆',
            0xE4C4 => '➔',
            0xE000..=0xE0FF => '•',
            _ => c,
        })
        .collect()
}

/// The columns and rows of a table, with those in groups.
pub fn gather<'a>(e: El<'a>, head: bool, f: &mut dyn FnMut(El<'a>, bool)) {
    for c in e.elements() {
        match c.name() {
            "table-column" | "table-row" => f(c, head),
            "table-header-rows" => gather(c, true, f),
            "table-header-columns" | "table-columns" | "table-column-group" | "table-rows" | "table-row-group" => gather(c, head, f),
            _ => {}
        }
    }
}

fn number_format(f: &str) -> &'static str {
    match f {
        "a" => "lowerLetter",
        "A" => "upperLetter",
        "i" => "lowerRoman",
        "I" => "upperRoman",
        _ => "decimal",
    }
}

/// Widths and gaps of columns on a page of this width, and whether lines
/// are between them.
fn columns(e: Option<El>, width: f32) -> (Vec<(f32, f32)>, bool) {
    let Some(e) = e else { return Default::default() };
    let n = e.num::<usize>("column-count").unwrap_or(1).min(20);
    if n < 2 {
        return Default::default();
    }
    let line = e.child("column-sep").is_some_and(|s| s.attr("style") != Some("none"));
    let gap = e.attr("column-gap").and_then(len).unwrap_or(0.0);
    let list: Vec<(f32, f32, f32)> = e.elements().filter(|c| c.name() == "column").map(|c| {
        let size = |n: &str| c.attr(n).and_then(len).unwrap_or(0.0);
        (c.attr("rel-width").and_then(|r| r.trim_end_matches('*').parse().ok()).unwrap_or(1.0f32).max(1.0), size("start-indent"), size("end-indent"))
    }).collect();
    let total: f32 = list.iter().map(|c| c.0).sum();
    if list.len() == n && gap == 0.0 {
        let v = (0..n).map(|i| {
            let c = list[i];
            let next = list.get(i + 1).map_or(0.0, |c| c.1);
            ((c.0 / total * width - c.1 - c.2).max(5.0), c.2 + next)
        });
        return (v.collect(), line);
    }
    let w = ((width - gap * (n - 1) as f32) / n as f32).max(5.0);
    ((0..n).map(|i| (w, if i + 1 < n { gap } else { 0.0 })).collect(), line)
}

impl<'a> Sink<'a> for Writer<'_, 'a> {
    fn text(&mut self, c: &Chars, t: &str) {
        if self.change.is_some() {
            return self.w.text(&Chars { change: self.change.clone(), ..c.clone() }, t);
        }
        if self.skip > 0 {
            let n = t.chars().count().min(self.skip);
            self.skip -= n;
            let rest: String = t.chars().skip(n).collect();
            return self.w.text(c, &rest);
        }
        self.w.text(c, t);
    }

    fn field(&mut self, c: &Chars, code: &'static str, shown: &str) {
        self.w.field(c, code, shown);
    }

    fn link(&mut self, to: Option<&str>) {
        match to {
            Some(t) if !t.is_empty() => self.w.link(t),
            Some(_) => {}
            None => self.w.end_link(),
        }
    }

    fn other(&mut self, e: El<'a>, c: &Chars) {
        match e.name() {
            "bookmark" | "bookmark-start" | "reference-mark" | "reference-mark-start" => {
                if let Some(n) = e.attr_text("name") {
                    self.w.bookmark(&n);
                }
            }
            "annotation" => {
                if self.o.asked.comments || self.o.asked.margin_comments {
                    self.w.comment(&self.o.comment(e));
                }
            }
            "change" | "change-start" | "change-end" => {
                let Some((by, gone)) = self.changes(e) else { return };
                let before = self.change.replace((true, by));
                for (i, p) in gone.elements().filter(|p| p.name() != "change-info").enumerate() {
                    if i > 0 {
                        Sink::text(self, c, "\n");
                    }
                    walk(self.o, self.scope, p, c, &mut true, self);
                }
                self.change = before;
            }
            "hidden-paragraph" => self.hide |= e.attr("is-hidden") == Some("true"),
            "note" | "footnote" | "endnote" => {
                let end = e.name() == "endnote" || e.attr("note-class") == Some("endnote");
                let Some(b) = e.elements().find(|b| b.name().ends_with("body")) else { return };
                if self.nest > 20 {
                    return;
                }
                let keep = (self.after, self.width, self.skip);
                (self.after, self.skip) = (0.0, 0);
                self.width = self.section.width - self.section.margin[1] - self.section.margin[3];
                self.nest += 1;
                self.w.open();
                self.mark = Some(end);
                self.blocks(b);
                self.mark = None;
                self.nest -= 1;
                let t = self.w.close();
                (self.after, self.width, self.skip) = keep;
                self.w.note(c, &t, end);
            }
            _ => self.shape(e, c),
        }
    }
}

impl<'a> Target<'a> for Writer<'_, 'a> {
    fn word(&self) -> bool {
        true
    }

    fn image(&mut self, key: &str, data: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<String> {
        if !self.images.contains_key(key) {
            let id = data().map(|d| self.w.media(d));
            self.images.insert(key.to_string(), id);
        }
        self.images[key].map(|i| format!("r{i}"))
    }

    fn chart(&mut self, xml: String) -> String {
        format!("r{}", self.w.chart(xml))
    }

    fn text(&mut self, e: El<'a>, style: &Style<'a>) -> String {
        let o = self.o;
        if !e.elements().any(|c| matches!(c.name(), "p" | "h" | "list" | "ordered-list" | "unordered-list" | "table" | "section" | "table-of-content")) || self.nest > 20 {
            return String::new();
        }
        // Frames hold text of the document, shapes text of their own.
        let base = if e.name() == "text-box" {
            None
        } else {
            let c = o.chars(&Chars { size: 18.0, ..Chars::default() }, &style.chain);
            let text: Vec<El> = style.text.map(|n| o.chain(self.scope, "paragraph", n)).iter().flat_map(|c| c.iter()).filter(|s| s.name() != "default-style").copied().collect();
            let c = o.chars(&c, &text);
            Some((c, std::rc::Rc::new(text.iter().chain(style.chain.iter()).copied().collect::<Vec<_>>())))
        };
        let base = std::mem::replace(&mut self.base, base);
        let lists = std::mem::take(&mut self.lists);
        let i = shapes::insets(style);
        let keep = (self.width, self.after, self.break_page, self.skip, std::mem::take(&mut self.waiting));
        let place = e.attr("width").and_then(len);
        self.width = (place.unwrap_or(self.width) - i[1] - i[3]).max(10.0);
        (self.after, self.break_page, self.skip) = (0.0, false, 0);
        self.nest += 1;
        self.w.open();
        self.blocks(e);
        self.place_waiting();
        let t = self.w.close();
        self.nest -= 1;
        (self.width, self.after, self.break_page, self.skip, self.waiting) = keep;
        self.lists = lists;
        self.base = base;
        format!("<txbx><txbxContent>{t}</txbxContent></txbx>{}", shapes::body_props(e, style, o.old))
    }

    fn formula(&mut self, math: &str) -> String {
        self.w.open();
        self.w.raw(math);
        self.w.para(&Para::default(), &Chars::default());
        let t = self.w.close();
        format!("<txbx><txbxContent>{t}</txbxContent></txbx><bodyPr wrap=\"none\" lIns=\"0\" rIns=\"0\" tIns=\"0\" bIns=\"0\" anchor=\"ctr\"/>")
    }

    fn label(&mut self, text: &str, size: f32, align: &str, left: f32) -> String {
        let c = Chars { font: "Liberation Sans".into(), size, ..Chars::default() };
        self.w.open();
        self.w.text(&c, text);
        self.w.para(&Para { align: if align == "ctr" { "center" } else { "left" }, ..Para::default() }, &c);
        let t = self.w.close();
        format!("<txbx><txbxContent>{t}</txbxContent></txbx><bodyPr wrap=\"none\" lIns=\"{}\" rIns=\"25400\" tIns=\"0\" bIns=\"0\" anchor=\"ctr\"/>", super::super::word::emu(left))
    }

    fn link(&mut self, to: &str) -> Option<String> {
        self.links.get(to).cloned()
    }
}
