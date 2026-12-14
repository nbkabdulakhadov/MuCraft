//! EPUB (2/3) documents: container and OPF spine, XHTML chapters with a
//! small CSS subset, and a reflow layout engine (blocks, inline styles,
//! word wrapping, alignment, lists, images, pagination).

use super::svg::{css_matches, parse_css, parse_decls, parse_len, Selector};
use super::xml::{self, Element, Node};
use super::zip::{resolve_path, Zip};
use super::{image_doc::decode_image_file, system_font, PagedDocument, TextFont};
use crate::error::{Error, Result};
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::render::device::{Device, Paint, PaintState};
use crate::render::fontsub::load_unicode_fallback;
use crate::render::image::Image;
use std::sync::Arc;

/// Layout parameters (points).
/// A5, like common reader defaults.
const PAGE_W: f32 = 420.0;
const PAGE_H: f32 = 595.0;
const MARGIN: f32 = 27.0;
const EM: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct FontKey {
    mono: bool,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Debug)]
struct InlineStyle {
    font: FontKey,
    size: f32,
    color: [u8; 3],
    shift: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Debug)]
struct BlockStyle {
    align: Align,
    indent_left: f32,
    text_indent: f32,
    margin_top: f32,
    margin_bottom: f32,
    pre: bool,
    page_break_before: bool,
}

enum Item {
    Text { x: f32, y: f32, size: f32, font: FontKey, color: [u8; 3], text: String },
    Image { x: f32, y: f32, w: f32, h: f32, img: Arc<Image> },
    Rule { x: f32, y: f32, w: f32 },
}

#[derive(Default)]
struct Page {
    items: Vec<Item>,
    text: String,
}

struct Fonts {
    fonts: Vec<(FontKey, Option<Arc<TextFont>>)>,
    fallback: Option<Arc<TextFont>>,
}

impl Fonts {
    fn new() -> Fonts {
        Fonts { fonts: Vec::new(), fallback: load_unicode_fallback().map(|p| Arc::new(TextFont::new(p))) }
    }

    fn get(&mut self, k: FontKey) -> Option<Arc<TextFont>> {
        if let Some((_, f)) = self.fonts.iter().find(|(key, _)| *key == k) {
            return f.clone();
        }
        let f = system_font(if k.mono { "monospace" } else { "serif" }, k.bold, k.italic);
        self.fonts.push((k, f.clone()));
        f
    }

    /// Font and glyph for a character (falling back for missing glyphs).
    fn glyph(&mut self, k: FontKey, c: char) -> Option<(Arc<TextFont>, u32)> {
        let f = self.get(k)?;
        let g = f.gid(c);
        if g == 0 && !c.is_whitespace() {
            if let Some(fb) = &self.fallback {
                let g2 = fb.gid(c);
                if g2 != 0 {
                    return Some((fb.clone(), g2));
                }
            }
        }
        Some((f, g))
    }

    fn width(&mut self, k: FontKey, size: f32, s: &str) -> f32 {
        s.chars().map(|c| self.glyph(k, c).map(|(f, g)| f.advance(g) * size).unwrap_or(size * 0.5)).sum()
    }
}

struct Word {
    text: String,
    style: InlineStyle,
    width: f32,
    /// Space follows this word.
    space_after: bool,
}

struct Layout<'a> {
    fonts: &'a mut Fonts,
    pages: Vec<Page>,
    y: f32,
    pending_margin: f32,
}

impl Layout<'_> {
    fn page(&mut self) -> &mut Page {
        if self.pages.is_empty() {
            self.pages.push(Page::default());
        }
        self.pages.last_mut().unwrap()
    }

    fn new_page(&mut self) {
        self.pages.push(Page::default());
        self.y = MARGIN;
        self.pending_margin = 0.0;
    }

    fn ensure_space(&mut self, h: f32) {
        if self.y + h > PAGE_H - MARGIN && self.y > MARGIN + 0.5 {
            self.new_page();
        }
    }

    /// Lays out a paragraph of words.
    fn paragraph(&mut self, words: &[Word], bs: &BlockStyle) {
        if words.is_empty() {
            return;
        }
        self.y += self.pending_margin.max(bs.margin_top);
        self.pending_margin = 0.0;
        let x0 = MARGIN + bs.indent_left;
        let width = (PAGE_W - MARGIN - x0).max(EM * 4.0);
        let mut i = 0;
        let mut first = true;
        while i < words.len() {
            // Collect a line.
            let indent = if first { bs.text_indent } else { 0.0 };
            let avail = width - indent;
            let mut j = i;
            let mut w = 0f32;
            let mut forced = false;
            while j < words.len() {
                let wd = &words[j];
                if wd.text == "\n" {
                    forced = true;
                    j += 1;
                    break;
                }
                let space = if j > i && words[j - 1].space_after { self.fonts.width(words[j - 1].style.font, words[j - 1].style.size, " ") } else { 0.0 };
                if j > i && w + space + wd.width > avail {
                    break;
                }
                w += space + wd.width;
                j += 1;
            }
            if j == i {
                j = i + 1; // a single over-long word
            }
            let line = &words[i..j];
            let line: Vec<&Word> = line.iter().filter(|w| w.text != "\n").collect();
            let lh = line.iter().map(|w| w.style.size).fold(EM, f32::max) * 1.25;
            self.ensure_space(lh);
            let baseline = self.y + lh * 0.8;
            let gaps = line.iter().take(line.len().saturating_sub(1)).filter(|w| w.space_after).count();
            let last_line = j >= words.len() || forced;
            let (mut x, extra) = match bs.align {
                Align::Center => (x0 + indent + (avail - w) / 2.0, 0.0),
                Align::Right => (x0 + indent + avail - w, 0.0),
                Align::Justify if !last_line && gaps > 0 => (x0 + indent, (avail - w) / gaps as f32),
                _ => (x0 + indent, 0.0),
            };
            let mut line_text = String::new();
            for (k, wd) in line.iter().enumerate() {
                self.page_items_text(x, baseline - wd.style.shift, wd);
                line_text.push_str(&wd.text);
                x += wd.width;
                if k + 1 < line.len() && wd.space_after {
                    x += self.fonts.width(wd.style.font, wd.style.size, " ") + extra;
                    line_text.push(' ');
                }
            }
            let p = self.page();
            p.text.push_str(&line_text);
            p.text.push('\n');
            self.y += lh;
            i = j;
            first = false;
        }
        self.pending_margin = bs.margin_bottom;
    }

    fn page_items_text(&mut self, x: f32, y: f32, w: &Word) {
        let item = Item::Text { x, y, size: w.style.size, font: w.style.font, color: w.style.color, text: w.text.clone() };
        self.page().items.push(item);
    }

    fn image(&mut self, img: Arc<Image>, bs: &BlockStyle) {
        self.y += self.pending_margin.max(bs.margin_top);
        self.pending_margin = 0.0;
        let maxw = PAGE_W - 2.0 * MARGIN - bs.indent_left;
        let maxh = PAGE_H - 2.0 * MARGIN;
        // Images at 96 dpi, shrunk to fit.
        let (mut w, mut h) = (img.w as f32 * 0.75, img.h as f32 * 0.75);
        let s = (maxw / w).min(maxh / h).min(1.0);
        w *= s;
        h *= s;
        self.ensure_space(h);
        let x = match bs.align {
            Align::Center => MARGIN + bs.indent_left + (maxw - w) / 2.0,
            Align::Right => PAGE_W - MARGIN - w,
            _ => MARGIN + bs.indent_left,
        };
        let y = self.y;
        self.page().items.push(Item::Image { x, y, w, h, img });
        self.y += h;
        self.pending_margin = bs.margin_bottom;
    }

    fn rule(&mut self) {
        self.y += self.pending_margin.max(EM * 0.5);
        self.ensure_space(EM);
        let y = self.y + EM * 0.25;
        self.page().items.push(Item::Rule { x: MARGIN, y, w: PAGE_W - 2.0 * MARGIN });
        self.y += EM * 0.5;
        self.pending_margin = EM * 0.5;
    }
}

struct Chapter<'a> {
    zip: &'a Zip,
    path: String,
    css: Vec<(Selector, Vec<(String, String)>)>,
}

fn block_tag(t: &str) -> bool {
    matches!(
        t,
        "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "ul" | "ol" | "blockquote" | "pre" | "section" | "article"
            | "header" | "footer" | "body" | "table" | "tr" | "dl" | "dt" | "dd" | "figure" | "figcaption" | "center" | "aside"
            | "nav" | "address" | "hr" | "br_block"
    )
}

impl<'a> Chapter<'a> {
    fn decls(&self, e: &Element) -> Vec<(String, String)> {
        let mut d = Vec::new();
        for (sel, decls) in &self.css {
            if css_matches(sel, e) {
                d.extend(decls.iter().cloned());
            }
        }
        if let Some(st) = e.attr("style") {
            d.extend(parse_decls(st));
        }
        d
    }

    fn styles(&self, e: &Element, inl: &InlineStyle, blk: &BlockStyle) -> (InlineStyle, BlockStyle, bool) {
        let mut s = inl.clone();
        let mut b = blk.clone();
        let tag = e.tag();
        match tag {
            "b" | "strong" | "th" => s.font.bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => s.font.italic = true,
            "code" | "tt" | "kbd" | "samp" => s.font.mono = true,
            "sup" => {
                s.size *= 0.7;
                s.shift += inl.size * 0.35;
            }
            "sub" => {
                s.size *= 0.7;
                s.shift -= inl.size * 0.15;
            }
            "small" => s.size *= 0.85,
            "big" => s.size *= 1.2,
            "a" => s.color = [0, 0, 160],
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let f = match tag {
                    "h1" => 2.0,
                    "h2" => 1.5,
                    "h3" => 1.17,
                    "h4" => 1.0,
                    "h5" => 0.83,
                    _ => 0.67,
                };
                s.size = EM * f;
                s.font.bold = true;
                b.margin_top = s.size * 0.8;
                b.margin_bottom = s.size * 0.5;
                b.text_indent = 0.0;
            }
            "p" => {
                b.margin_top = EM * 0.5;
                b.margin_bottom = EM * 0.5;
            }
            "blockquote" => {
                b.indent_left += EM * 2.0;
                b.margin_top = EM * 0.5;
                b.margin_bottom = EM * 0.5;
            }
            "ul" | "ol" | "dd" => b.indent_left += EM * 2.0,
            "pre" => {
                s.font.mono = true;
                b.pre = true;
                b.margin_top = EM * 0.5;
                b.margin_bottom = EM * 0.5;
            }
            "center" => b.align = Align::Center,
            _ => {}
        }
        if let Some(a) = e.attr("align") {
            b.align = match a {
                "center" => Align::Center,
                "right" => Align::Right,
                "justify" => Align::Justify,
                _ => Align::Left,
            };
        }
        let mut hidden = false;
        for (k, v) in self.decls(e) {
            let v = v.trim().to_ascii_lowercase();
            match k.as_str() {
                "font-weight" => s.font.bold = v == "bold" || v == "bolder" || v.parse::<u32>().map(|w| w >= 600).unwrap_or(false),
                "font-style" => s.font.italic = v == "italic" || v == "oblique",
                "font-family" => s.font.mono = v.contains("mono") || v.contains("courier"),
                "font-size" => {
                    let named = match v.as_str() {
                        "xx-small" => Some(0.6),
                        "x-small" => Some(0.75),
                        "small" | "smaller" => Some(0.89),
                        "medium" => Some(1.0),
                        "large" | "larger" => Some(1.2),
                        "x-large" => Some(1.5),
                        "xx-large" => Some(2.0),
                        _ => None,
                    };
                    s.size = match named {
                        Some(f) => EM * f,
                        None => parse_len(&v, inl.size, inl.size).map(|px| if v.ends_with("pt") { px * 0.75 } else if v.ends_with("px") { px * 0.75 } else { px }).unwrap_or(s.size),
                    }
                    .clamp(4.0, 72.0);
                }
                "color" => {
                    if let Some(c) = super::svg::parse_color(&v, s.color) {
                        s.color = c;
                    }
                }
                "text-align" => {
                    b.align = match v.as_str() {
                        "center" => Align::Center,
                        "right" | "end" => Align::Right,
                        "justify" => Align::Justify,
                        _ => Align::Left,
                    }
                }
                "text-indent" => b.text_indent = parse_len(&v, s.size, PAGE_W).unwrap_or(0.0),
                "margin-top" => b.margin_top = parse_len(&v, s.size, PAGE_W).unwrap_or(b.margin_top),
                "margin-bottom" => b.margin_bottom = parse_len(&v, s.size, PAGE_W).unwrap_or(b.margin_bottom),
                "margin-left" | "padding-left" => b.indent_left += parse_len(&v, s.size, PAGE_W).unwrap_or(0.0).clamp(0.0, PAGE_W / 3.0),
                "display" if v == "none" => hidden = true,
                "page-break-before" | "break-before" => b.page_break_before = v == "always" || v == "page",
                _ => {}
            }
        }
        (s, b, hidden)
    }

    /// Collects inline words of `e` (stopping at nested blocks, which are
    /// flushed through `flush`).
    fn flow(&self, lay: &mut Layout<'_>, e: &Element, inl: &InlineStyle, blk: &BlockStyle, words: &mut Vec<Word>, list_counter: &mut Vec<u32>, depth: u32) {
        if depth > 64 {
            return;
        }
        for c in &e.children {
            match c {
                Node::Text(t) => self.text(lay, t, inl, blk, words),
                Node::Element(ch) => {
                    let tag = ch.tag();
                    if matches!(tag, "script" | "style" | "head" | "title" | "svg" | "math") {
                        continue;
                    }
                    let (s, b, hidden) = self.styles(ch, inl, blk);
                    if hidden {
                        continue;
                    }
                    match tag {
                        "br" => words.push(Word { text: "\n".into(), style: s, width: 0.0, space_after: false }),
                        "img" | "image" => {
                            let src = ch.attr("src").or_else(|| ch.attr("href")).unwrap_or("");
                            let p = resolve_path(&self.path, src);
                            if let Some(img) = self.zip.read_name(&p).and_then(|d| decode_image_file(&d)) {
                                lay.paragraph(&std::mem::take(words), blk);
                                lay.image(Arc::new(img), &b);
                            }
                        }
                        "hr" => {
                            lay.paragraph(&std::mem::take(words), blk);
                            lay.rule();
                        }
                        t if block_tag(t) => {
                            lay.paragraph(&std::mem::take(words), blk);
                            if b.page_break_before && lay.y > MARGIN + 1.0 {
                                lay.new_page();
                            }
                            if t == "ol" || t == "ul" {
                                list_counter.push(if t == "ol" { 1 } else { 0 });
                            }
                            let mut inner = Vec::new();
                            let mut b = b;
                            if t == "li" {
                                let marker = match list_counter.last_mut() {
                                    Some(n) if *n > 0 => {
                                        let m = format!("{}.", n);
                                        *n += 1;
                                        m
                                    }
                                    _ => "•".to_string(),
                                };
                                let w = lay.fonts.width(s.font, s.size, &marker);
                                // Hanging indent: the marker sits left of the item text.
                                let hang = w + lay.fonts.width(s.font, s.size, " ");
                                b.indent_left += hang;
                                b.text_indent = -hang;
                                inner.push(Word { text: marker, style: s.clone(), width: w, space_after: true });
                            }
                            self.flow(lay, ch, &s, &b, &mut inner, list_counter, depth + 1);
                            lay.paragraph(&inner, &b);
                            if t == "ol" || t == "ul" {
                                list_counter.pop();
                            }
                            if matches!(t, "td" | "th") {
                                words.push(Word { text: " ".into(), style: s, width: 0.0, space_after: true });
                            }
                        }
                        _ => self.flow(lay, ch, &s, blk, words, list_counter, depth + 1),
                    }
                }
            }
        }
    }

    fn text(&self, lay: &mut Layout<'_>, t: &str, s: &InlineStyle, blk: &BlockStyle, words: &mut Vec<Word>) {
        if blk.pre {
            for (i, line) in t.split('\n').enumerate() {
                if i > 0 {
                    words.push(Word { text: "\n".into(), style: s.clone(), width: 0.0, space_after: false });
                }
                if !line.is_empty() {
                    let w = lay.fonts.width(s.font, s.size, line);
                    words.push(Word { text: line.to_string(), style: s.clone(), width: w, space_after: false });
                }
            }
            return;
        }
        let leading_space = t.starts_with(char::is_whitespace);
        if leading_space {
            if let Some(last) = words.last_mut() {
                last.space_after = true;
            }
        }
        let parts: Vec<&str> = t.split_whitespace().collect();
        let trailing = t.ends_with(char::is_whitespace);
        for (i, p) in parts.iter().enumerate() {
            let w = lay.fonts.width(s.font, s.size, p);
            words.push(Word { text: p.to_string(), style: s.clone(), width: w, space_after: i + 1 < parts.len() || trailing });
        }
    }
}

pub struct EpubDocument {
    pages: Vec<Page>,
    fonts: std::sync::Mutex<Fonts>,
    pub title: String,
}

impl EpubDocument {
    pub fn open(zip: Zip) -> Result<Box<dyn PagedDocument>> {
        let container = zip.read_name("META-INF/container.xml").and_then(|d| xml::parse(&xml::decode_text(&d)));
        let opf_path = container
            .as_ref()
            .and_then(|c| c.find("rootfile"))
            .and_then(|r| r.attr("full-path"))
            .map(|s| s.to_string())
            .or_else(|| zip.entries.iter().find(|e| e.name.ends_with(".opf")).map(|e| e.name.clone()))
            .ok_or_else(|| Error::Syntax("EPUB without package document".into()))?;
        let opf = zip.read_name(&opf_path).and_then(|d| xml::parse(&xml::decode_text(&d))).ok_or_else(|| Error::Syntax("bad OPF".into()))?;
        let title = opf.find("title").map(|t| t.text()).unwrap_or_default();
        let mut manifest = std::collections::HashMap::new();
        if let Some(m) = opf.find("manifest") {
            for it in m.elements() {
                if let (Some(id), Some(href)) = (it.attr("id"), it.attr("href")) {
                    manifest.insert(id.to_string(), resolve_path(&opf_path, href));
                }
            }
        }
        let spine: Vec<String> = opf.find("spine").map(|s| s.elements().filter_map(|i| i.attr("idref")).filter_map(|id| manifest.get(id).cloned()).collect()).unwrap_or_default();
        if spine.is_empty() {
            return Err(Error::Syntax("EPUB has an empty spine".into()));
        }
        let mut fonts = Fonts::new();
        let mut lay = Layout { fonts: &mut fonts, pages: Vec::new(), y: MARGIN, pending_margin: 0.0 };
        for (ci, path) in spine.iter().enumerate() {
            let Some(data) = zip.read_name(path) else { continue };
            let Some(html) = xml::parse(&xml::decode_text(&data)) else { continue };
            // Stylesheets: linked and embedded.
            let mut css = Vec::new();
            if let Some(head) = html.find("head") {
                for l in head.elements() {
                    if l.tag() == "link" && l.attr("rel").map(|r| r.contains("stylesheet")).unwrap_or(false) {
                        if let Some(d) = l.attr("href").and_then(|h| zip.read_name(&resolve_path(path, h))) {
                            css.extend(parse_css(&String::from_utf8_lossy(&d)));
                        }
                    } else if l.tag() == "style" {
                        css.extend(parse_css(&l.text()));
                    }
                }
            }
            if ci > 0 || !lay.pages.is_empty() {
                lay.new_page();
            }
            let ch = Chapter { zip: &zip, path: path.clone(), css };
            let body = html.find("body").unwrap_or(&html);
            let inl = InlineStyle { font: FontKey { mono: false, bold: false, italic: false }, size: EM, color: [0, 0, 0], shift: 0.0 };
            let blk = BlockStyle { align: Align::Left, indent_left: 0.0, text_indent: 0.0, margin_top: 0.0, margin_bottom: 0.0, pre: false, page_break_before: false };
            let mut words = Vec::new();
            let mut counters = Vec::new();
            ch.flow(&mut lay, body, &inl, &blk, &mut words, &mut counters, 0);
            lay.paragraph(&words, &blk);
        }
        let mut pages = std::mem::take(&mut lay.pages);
        if pages.is_empty() {
            pages.push(Page::default());
        }
        Ok(Box::new(EpubDocument { pages, fonts: std::sync::Mutex::new(fonts), title }))
    }
}

impl PagedDocument for EpubDocument {
    fn format(&self) -> &'static str {
        "EPUB"
    }
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_size(&self, _: usize) -> (f32, f32) {
        (PAGE_W, PAGE_H)
    }
    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        let Some(p) = self.pages.get(i) else { return };
        let mut fonts = self.fonts.lock().unwrap();
        for it in &p.items {
            match it {
                Item::Text { x, y, size, font, color, text } => {
                    let ps = PaintState { paint: Paint::Solid(*color), alpha: 1.0, blend: BlendMode::Normal };
                    let mut pen = *x;
                    for c in text.chars() {
                        if let Some((f, g)) = fonts.glyph(*font, c) {
                            let path = f.outline(g);
                            if !path.is_empty() {
                                // Synthesize italics when the font lacks them? Fonts are true italics here.
                                let m = Matrix::new(*size, 0.0, 0.0, *size, pen, *y).concat(ctm);
                                dev.fill_path(&path, false, &m, &ps);
                            }
                            pen += f.advance(g) * size;
                        }
                    }
                }
                Item::Image { x, y, w, h, img } => {
                    let m = Matrix::new(*w, 0.0, 0.0, -*h, *x, *y + *h).concat(ctm);
                    dev.fill_image(img, &m, 1.0, BlendMode::Normal);
                }
                Item::Rule { x, y, w } => {
                    let mut path = Path::new();
                    path.rect(*x, *y, *w, 0.75);
                    dev.fill_path(&path, false, ctm, &PaintState { paint: Paint::Solid([128, 128, 128]), alpha: 1.0, blend: BlendMode::Normal });
                }
            }
        }
    }
    fn page_text(&self, i: usize) -> String {
        self.pages.get(i).map(|p| p.text.clone()).unwrap_or_default()
    }
}
