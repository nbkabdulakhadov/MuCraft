//! Presentations of PowerPoint 95: records with a header of 16 bytes (kind,
//! number, length and a tag). What its records hold follows the notes in
//! craft-libs, whose authors learned it from files that it wrote.

use super::cfb::Cfb;
use super::deck::{self, Bullet, Deck, Lines, Run};
use super::escher::{self, i32_at, u16_at, u32_at, Look, Props, Shape};
use super::package::Package;
use super::word::emu;
use crate::error::{Error, Result};
use crate::util::codepage;
use std::fmt::Write;

const UNIT: f32 = 8.0;
/// Shapes of this kind have their points in their data.
const FREEFORM: u16 = 0xFFF;
/// And these the box, start and length of an arc.
const ARC: u16 = 0xFFE;

type Scheme = [[u8; 3]; 8];

#[derive(Clone, Copy)]
struct Rec<'a> {
    kind: u32,
    tag: u32,
    body: &'a [u8],
}

fn records(d: &[u8]) -> impl Iterator<Item = Rec<'_>> {
    let mut p = 0;
    std::iter::from_fn(move || {
        let h = d.get(p..p + 16)?;
        let len = u32_at(h, 8) as usize;
        let body = &d[p + 16..(p + 16).saturating_add(len).min(d.len())];
        p = (p + 16).saturating_add(len);
        Some(Rec { kind: u32_at(h, 0), tag: u32_at(h, 12), body })
    })
}

impl<'a> Rec<'a> {
    fn child(&self, kind: u32) -> Option<Rec<'a>> {
        records(self.body).find(|r| r.kind == kind)
    }

    /// What is down a path of records.
    fn at(&self, path: &[u32]) -> Option<Rec<'a>> {
        path.iter().try_fold(*self, |r, k| r.child(*k))
    }

    /// The entries of a list of slots: what is before each end.
    fn slots(&self, kind: u32) -> Vec<Option<Rec<'a>>> {
        let (mut out, mut now) = (Vec::new(), None);
        for r in records(self.body) {
            if r.kind == 2017 {
                out.push(now.take());
            } else if r.kind == kind && now.is_none() {
                now = Some(r);
            }
        }
        out
    }
}

/// Whether the stream is of that version.
pub fn is_old(d: &[u8]) -> bool {
    document(d).is_some()
}

fn document(d: &[u8]) -> Option<Rec<'_>> {
    records(d).next().filter(|r| r.kind == 3)?.child(1000).filter(|r| r.child(1001).is_some())
}

/// A slide or a master.
struct Sheet<'a> {
    rec: Rec<'a>,
    id: u32,
    master: u32,
    /// Whether it shows the objects, the colours and the background of its
    /// master.
    follows: [bool; 3],
    scheme: Option<Scheme>,
}

impl<'a> Sheet<'a> {
    fn new(rec: Rec<'a>) -> Sheet<'a> {
        let atom = rec.child(1007).map_or(&[][..], |a| a.body);
        let flags = rec.child(1005).map_or(&[][..], |a| a.body);
        let scheme = rec.at(&[1012, 2031]).map(|s| {
            let mut c = DEFAULT;
            for (i, c) in c.iter_mut().enumerate().take(u32_at(s.body, 0) as usize) {
                *c = std::array::from_fn(|k| s.body.get(4 + 4 * i + k).copied().unwrap_or(0));
            }
            c
        });
        Sheet { rec, id: u32_at(atom, 0), master: u32_at(atom, 4), follows: [16, 17, 20].map(|i| flags.get(i) != Some(&0)), scheme }
    }
}

const DEFAULT: Scheme = [[255; 3], [0; 3], [0x96; 3], [0; 3], [0, 0xCC, 0x99], [0x33, 0x33, 0xCC], [0xCC, 0xCC, 0xFF], [0xB2; 3]];

struct Reader<'a> {
    fonts: Vec<String>,
    rulers: Vec<Option<Rec<'a>>>,
    /// What the fields in texts show.
    fields: Vec<u16>,
    pictures: Vec<Option<String>>,
    /// Half of the slide, from whose middle places are measured.
    half: (f32, f32),
}

/// A colour of a format: itself, or a number in the scheme.
fn color(d: &[u8], at: usize, scheme: &Scheme) -> [u8; 3] {
    match d.get(at..at + 4) {
        Some([r, g, b, 0xFE]) => [*r, *g, *b],
        Some([_, _, _, i]) => scheme[(*i & 7) as usize],
        _ => [0; 3],
    }
}

fn number([r, g, b]: [u8; 3]) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub fn read(c: &Cfb, d: &[u8]) -> Result<Package> {
    let doc = document(d).ok_or_else(|| Error::Syntax("no presentation in the file".into()))?;
    let atom = doc.child(1001).map_or(&[][..], |a| a.body);
    let size = |p: usize, d: f32| Some(i32_at(atom, p) as f32 / UNIT).filter(|v| *v >= 10.0 && *v < 10_000.0).unwrap_or(d);
    let mut deck = Deck::new(size(0, 720.0), size(4, 540.0));
    (deck.title, deck.author) = c.summary();
    let mut r = Reader { fonts: Vec::new(), rulers: Vec::new(), fields: Vec::new(), pictures: Vec::new(), half: (deck.size.0 / 2.0, deck.size.1 / 2.0) };
    if let Some(env) = doc.child(1010) {
        for l in records(env.body).filter(|l| l.kind == 2005) {
            let v: Vec<String> = l.slots(4022).into_iter().map(|f| f.and_then(|f| f.child(4023)).map_or(String::new(), |a| text(a.body.get(28..60).unwrap_or(&[])))).collect();
            if v.iter().any(|f| !f.is_empty()) {
                r.fonts = v;
                break;
            }
        }
        r.rulers = env.child(4016).map(|l| l.slots(4069)).unwrap_or_default().into_iter().map(|l| l.and_then(|l| l.child(4019))).collect();
        r.fields = env.child(2027).map(|l| l.slots(4056)).unwrap_or_default().into_iter().map(|f| f.map_or(0, |f| u16_at(f.body, 0))).collect();
        for p in env.child(2006).map(|l| l.slots(4028)).unwrap_or_default() {
            let file = p.and_then(|p| p.at(&[4037, 4033])).filter(|m| matches!(m.body.get(..2), Some([1 | 2, 0])));
            r.pictures.push(file.map(|m| {
                let size = p.and_then(|p| p.at(&[4037, 4038])).map_or(&[][..], |h| h.body);
                // The size in hundredths of a millimetre, when the header has one.
                let side = |i: usize| Some(i32_at(size, i) as f32 * 72.0 / 2540.0).filter(|v| *v > 1.0 && *v < 10_000.0).unwrap_or(400.0);
                deck.media(escher::placeable(m.body.to_vec(), side(8), side(12)))
            }));
        }
    }
    let (mut slides, mut masters) = (Vec::new(), Vec::new());
    for s in records(doc.body).filter(|l| l.kind == 2000).flat_map(|l| records(l.body)) {
        match s.kind {
            1006 if s.child(1007).is_some() => slides.push(Sheet::new(s)),
            1016 => masters.push(Sheet::new(s)),
            _ => {}
        }
    }
    for (i, s) in slides.iter().enumerate() {
        let number = i + 1;
        let master = masters.iter().find(|m| m.id == s.master).or(masters.first());
        let scheme = if s.follows[1] { master.and_then(|m| m.scheme).or(s.scheme) } else { s.scheme }.unwrap_or(DEFAULT);
        let back = if s.follows[2] { master.or(Some(s)) } else { Some(s) };
        let mut bg = String::new();
        // The shape before the list of objects.
        let shape = back.and_then(|b| records(b.rec.body).take_while(|r| r.kind != 3000).find(|r| r.kind == 3008));
        let fill = shape.and_then(|s| s.child(3005)).filter(|f| f.body.get(12) != Some(&0xFF)).map_or(scheme[0], |f| color(f.body, 20, &scheme));
        let _ = write!(bg, "<solidFill><srgbClr val=\"{}\"/></solidFill>", super::word::hex(fill));
        let mut out = String::new();
        if let Some(m) = master.filter(|_| s.follows[0]) {
            r.objects(&m.rec, &scheme, number, true, &mut out);
        }
        r.objects(&s.rec, &scheme, number, false, &mut out);
        deck.slide(&bg, &out);
    }
    if deck.len() == 0 {
        return Err(Error::Syntax("presentation without slides".into()));
    }
    Ok(deck.finish())
}

fn text(d: &[u8]) -> String {
    codepage::decode(1252, &d[..d.iter().position(|c| *c == 0).unwrap_or(d.len())])
}

impl<'a> Reader<'a> {
    fn objects(&self, sheet: &Rec<'a>, scheme: &Scheme, number: usize, master: bool, out: &mut String) {
        let Some(list) = sheet.child(3000) else { return };
        let color = |v: u32| [v as u8, (v >> 8) as u8, (v >> 16) as u8];
        let picture = |n: usize| self.pictures.get(n - 1).cloned().flatten();
        let look = Look { color: &color, picture: &picture };
        for x in self.shapes(list.body, scheme, master, 0) {
            let Some(c) = x.child_anchor else { continue };
            let at = [c[0] as f32 / UNIT + self.half.0, c[1] as f32 / UNIT + self.half.1, c[2] as f32 / UNIT + self.half.0, c[3] as f32 / UNIT + self.half.1];
            let mut body = |x: &Shape| self.body(x, scheme, number);
            let mut object = |x: &Shape| match x.kind {
                FREEFORM => self.freeform(x, &look, scheme, number),
                ARC => self.arc(x, &look),
                _ => None,
            };
            out.push_str(&escher::plain_drawing(&x, at, &look, &mut body, &mut object));
        }
    }

    /// The objects of a list as shapes with the properties they would have
    /// in later versions.
    fn shapes(&self, d: &'a [u8], scheme: &Scheme, master: bool, depth: u8) -> Vec<Shape<'a>> {
        let mut out = Vec::new();
        for r in records(d) {
            let mut x = Shape::default();
            let mut p = Props::default();
            let format = r.child(3005).map_or(&[][..], |f| f.body);
            let side = |d: &[u8], p: usize| [0, 4, 8, 12].map(|i| i32_at(d, p + i));
            match r.kind {
                3001 if depth < 16 => {
                    let items = self.shapes(r.child(2000).or(r.child(3000)).map_or(&[][..], |l| l.body), scheme, master, depth + 1);
                    let mut all = items.iter().filter_map(|i| i.child_anchor);
                    let Some(first) = all.next() else { continue };
                    let b = all.fold(first, |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
                    x.child_anchor = Some(b);
                    x.group = Some((b, items));
                    out.push(x);
                    continue;
                }
                // What stands in for text on masters shows on no slide.
                3010 if master => continue,
                3008 | 3010 => {
                    let Some(g) = r.child(3009) else { continue };
                    x.child_anchor = Some(side(g.body, 12));
                    let code = g.body.first().map_or(-3, |c| *c as i8);
                    let bits = g.body.get(1).copied().unwrap_or(0);
                    let drawn = i32_at(g.body, 28);
                    x.kind = if (-3..=14).contains(&code) { (code as i16 + 4) as u16 } else { 1 };
                    if r.kind == 3010 {
                        x.kind = 1;
                    }
                    // Angles go the other way, in sixteenths of a degree.
                    // The angle is that before the shape was mirrored.
                    let side = if matches!(i32_at(format, 52), 1 | 2) { -1 } else { 1 };
                    let (mut turn, mut quarters) = (i32_at(format, 48).wrapping_mul(side), 0);
                    if code >= 0 && r.kind == 3008 {
                        quarters = (bits >> 4 & 3) as i32;
                        let mirror = bits & 0x40 != 0;
                        turn = if mirror { drawn - quarters * 1440 } else { quarters * 1440 + drawn };
                        x.flags |= if mirror { 0x40 } else { 0 };
                        if mirror {
                            quarters = -quarters;
                        }
                    }
                    if x.kind == 8 {
                        // These are wide at the bottom, unless mirrored.
                        x.flags = if x.flags & 0x40 != 0 { 0 } else { 0x80 };
                        quarters += if x.flags == 0 { 0 } else { 2 };
                    }
                    p.set(4, (turn.wrapping_neg().rem_euclid(5760) * 4096) as u32);
                    // The text stands upright whatever quarters its shape takes.
                    p.set(0x89, quarters.rem_euclid(4) as u32);
                    p.set(0x147, i32_at(g.body, 4) as u32);
                    if let Some(l) = r.child(4014) {
                        if let Some(n) = l.at(&[4053, 4036]) {
                            p.set(0x104, u32_at(n.body, 0).wrapping_add(1));
                            let c = l.child(4015).map_or(&[][..], |c| c.body);
                            for (i, id) in [0x102, 0x100, 0x103, 0x101].into_iter().enumerate() {
                                p.set(id, (i32_at(c, 4 * i).clamp(-10_000, 10_000) as f32 * 6.5536) as i32 as u32);
                            }
                        }
                    }
                }
                3014 => {
                    let Some(l) = r.child(3015) else { continue };
                    let [a, b, c, d] = side(l.body, 0);
                    x.kind = 20;
                    x.child_anchor = Some([a.min(c), b.min(d), a.max(c), b.max(d)]);
                    x.flags = if c < a { 0x40 } else { 0 } | if d < b { 0x80 } else { 0 };
                }
                3016 => {
                    let (Some(a), Some(points)) = (r.child(3017), r.child(3035)) else { continue };
                    x.kind = FREEFORM;
                    let [l, t, r, b] = side(a.body, 0);
                    x.child_anchor = Some([l.min(r), t.min(b), l.max(r), t.max(b)]);
                    x.data = Some(points.body);
                    x.id = (a.body.get(36) == Some(&1)) as u32;
                }
                3018 => {
                    let Some(a) = r.child(3019) else { continue };
                    let [l, t, r, b] = side(a.body, 0);
                    x.kind = ARC;
                    x.child_anchor = Some([l.min(r), t.min(b), l.max(r), t.max(b)]);
                    x.data = Some(a.body);
                }
                _ => continue,
            }
            let filled = format.get(12).is_some_and(|f| *f != 0xFF) && !matches!(x.kind, 20 | ARC);
            let lined = if format.is_empty() { matches!(r.kind, 3014 | 3016 | 3018) } else { format[0] != 0xFF };
            p.set(0x1BF, 0x10_0000 | (filled as u32) << 4);
            p.set(0x1FF, 0x8_0000 | (lined as u32) << 3);
            p.set(0x181, number(color(format, 20, scheme)));
            p.set(0x1C0, number(if format.is_empty() { scheme[1] } else { color(format, 4, scheme) }));
            p.set(0x183, number(color(format, 24, scheme)));
            let (style, variant) = (format.get(16).copied().unwrap_or(0), format.get(17).copied().unwrap_or(0));
            match format.get(13) {
                // Shading: along lines, from a corner or from the middle.
                Some(5) => {
                    p.set(0x180, if style < 5 { 4 } else { 5 });
                    p.set(0x18B, ([0, 90, 0, 45, -45].get(style as usize).copied().unwrap_or(0) * 65_536) as u32);
                    p.set(0x18C, [100, 0, -50, 50].get(variant as usize).copied().unwrap_or(100) as u32);
                }
                // Patterns, as the colour that they look like from afar.
                Some(4) => {
                    let (a, b) = (color(format, 20, scheme), color(format, 24, scheme));
                    p.set(0x181, number(std::array::from_fn(|i| ((a[i] as u16 + 2 * b[i] as u16) / 3) as u8)));
                }
                _ => {}
            }
            let width = [1u32, 2, 4, 6, 8, 10, 3, 4, 4, 6].get(format.get(3).copied().unwrap_or(0) as usize).copied().unwrap_or(1);
            p.set(0x1CB, width * 12_700);
            if let Some(d) = [0, 2, 6, 7, 8].get(format.get(1).copied().unwrap_or(0) as usize).filter(|d| **d > 0) {
                p.set(0x1CE, *d);
            }
            if let Some(h) = r.child(3007).filter(|_| x.id == 0) {
                for (i, id) in [0x1D0, 0x1D1].into_iter().enumerate() {
                    match h.body.get(i) {
                        Some(1) => {
                            p.set(id, 1);
                            p.set(0x1D2 + 2 * i as u16, 2);
                            p.set(0x1D3 + 2 * i as u16, 2);
                        }
                        Some(4) => p.set(id, 2),
                        _ => {}
                    }
                }
            }
            x.props = p;
            x.text = r.child(4001).map(|t| t.body);
            out.push(x);
        }
        out
    }

    fn frame(&self, c: [i32; 4]) -> String {
        format!(
            "<off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>",
            emu(c[0] as f32 / UNIT + self.half.0),
            emu(c[1] as f32 / UNIT + self.half.1),
            emu(c[2].saturating_sub(c[0]).max(1) as f32 / UNIT),
            emu(c[3].saturating_sub(c[1]).max(1) as f32 / UNIT)
        )
    }

    /// Part of an ellipse; angles go against the clock.
    fn arc(&self, x: &Shape, look: &Look) -> Option<String> {
        let (d, c) = (x.data?, x.child_anchor?);
        let (w, h) = (c[2].saturating_sub(c[0]).max(1), c[3].saturating_sub(c[1]).max(1));
        let (start, sweep, turn) = (i32_at(d, 16).wrapping_neg() as f64 / 16.0, i32_at(d, 20).wrapping_neg() as f64 / 16.0, i32_at(d, 24).wrapping_neg() as f64 / 16.0);
        let (sin, cos) = start.to_radians().sin_cos();
        let mut s = format!("<sp><spPr><xfrm rot=\"{}\">{}", (turn * 60_000.0) as i64, self.frame(c));
        let _ = write!(s, "<custGeom><pathLst><path w=\"{w}\" h=\"{h}\"><moveTo><pt x=\"{}\" y=\"{}\"/></moveTo>", (w as f64 / 2.0 * (1.0 + cos)) as i64, (h as f64 / 2.0 * (1.0 + sin)) as i64);
        let _ = write!(s, "<arcTo wR=\"{}\" hR=\"{}\" stAng=\"{}\" swAng=\"{}\"/></path></pathLst></custGeom>", w / 2, h / 2, (start * 60_000.0) as i64, (sweep * 60_000.0) as i64);
        escher::paint(&mut s, x, look, false, true);
        s.push_str("</spPr></sp>");
        Some(s)
    }

    fn freeform(&self, x: &Shape, look: &Look, scheme: &Scheme, number: usize) -> Option<String> {
        let (d, c) = (x.data?, x.child_anchor?);
        let n = (u16_at(d, 0) as usize).min(d.len() / 8);
        if n < 2 {
            return None;
        }
        let mut s = String::from("<sp><spPr>");
        let (w, h) = ((c[2].saturating_sub(c[0])).max(1), (c[3].saturating_sub(c[1])).max(1));
        s.push_str("<xfrm>");
        s.push_str(&self.frame(c));
        let _ = write!(s, "<custGeom><pathLst><path w=\"{w}\" h=\"{h}\">");
        for i in 0..n {
            let tag = if i == 0 { "moveTo" } else { "lnTo" };
            let _ = write!(s, "<{tag}><pt x=\"{}\" y=\"{}\"/></{tag}>", i32_at(d, 2 + 8 * i).wrapping_sub(c[0]), i32_at(d, 6 + 8 * i).wrapping_sub(c[1]));
        }
        if x.id == 1 {
            s.push_str("<close/>");
        }
        s.push_str("</path></pathLst></custGeom>");
        escher::paint(&mut s, x, look, false, true);
        s.push_str("</spPr>");
        s.push_str(&self.body(x, scheme, number).unwrap_or_default());
        s.push_str("</sp>");
        Some(s)
    }

    fn body(&self, x: &Shape, scheme: &Scheme, number: usize) -> Option<String> {
        let body = records(x.text?).find(|r| matches!(r.kind, 4002 | 4068))?;
        let runs = body.child(4064)?;
        let chars = records(runs.body).find(|r| r.kind == 2030 && r.tag == 0x35)?.body;
        if chars.is_empty() {
            return None;
        }
        let atom = body.child(4003).map_or(&[][..], |a| a.body);
        let mut p = x.props.clone();
        let place = atom.get(8).copied().unwrap_or(0);
        let anchor = (place >> 4 & 3).min(2) as u32 + if place & 2 == 0 && !atom.is_empty() { 3 } else { 0 };
        p.set(0x87, anchor);
        if atom.get(4).is_some_and(|f| f & 4 == 0) {
            p.set(0x85, 2);
        }
        // Where the text is within the box.
        if let Some(c) = x.child_anchor {
            for (i, id) in [0x81, 0x82, 0x83, 0x84].into_iter().enumerate() {
                let gap = (i32_at(atom, 20 + 4 * i).saturating_sub(c[i])).saturating_mul(if i < 2 { 1 } else { -1 });
                if (0..8000).contains(&gap) && atom.len() >= 36 {
                    p.set(id, gap as u32 * 12_700 / 8);
                }
            }
        }
        let mut s = String::from("<txBody>");
        s.push_str(&escher::body_props(&Shape { props: p, ..Default::default() }));
        let table = |tag: u32, size: usize| -> Vec<(usize, Vec<u8>)> {
            let mut end = 0usize;
            let parts = records(runs.body).filter(move |r| r.kind == 2028 && r.tag == tag).flat_map(|t| records(t.body)).filter(|a| a.kind == 2030);
            parts
                .flat_map(|a| a.body.chunks_exact(size))
                .take(chars.len() + 1)
                .filter(|e| u32_at(e, 0) > 0)
                .map(|e| {
                    end = end.saturating_add(u32_at(e, 0) as usize);
                    (end, e.to_vec())
                })
                .collect()
        };
        let (letters, paras, special) = (table(0x2F, 44), table(0x30, 72), table(0x31, 24));
        let ruler = body.child(4021).and_then(|r| self.rulers.get(u32_at(r.body, 0) as usize)).copied().flatten();
        fn find(v: &[(usize, Vec<u8>)], at: usize) -> &[u8] {
            v.get(v.partition_point(|e| e.0 <= at)).or(v.last()).map_or(&[], |e| &e.1)
        }
        let run = |at: usize| {
            let e = find(&letters, at);
            let style = u16_at(e, 28);
            Run {
                font: self.fonts.get(u16_at(e, 20) as usize).filter(|f| !f.is_empty()).cloned().unwrap_or_else(|| "Times New Roman".into()),
                size: Some(u16_at(e, 24) as f32).filter(|s| (1.0..=4000.0).contains(s)).unwrap_or(24.0),
                bold: style & 1 != 0,
                italic: style & 2 != 0,
                underline: style & 4 != 0,
                color: Some(color(e, 30, scheme)),
                rise: i32_at(e, 36).clamp(-100, 100) as f32 / 100.0,
                ..Default::default()
            }
        };
        let mut start = 0;
        for line in chars.split(|c| *c == 13) {
            let e = find(&paras, start).get(20..).unwrap_or(&[]);
            let level = e.get(24).copied().unwrap_or(0).min(4) as usize;
            let margin = |i: usize| ruler.map_or(0.0, |r| (i32_at(r.body, 8 * level + i) as f32 / UNIT).clamp(0.0, 4000.0));
            let space = |p: usize, d: f32| if e.len() < 44 { d } else { (i32_at(e, p) as f32).clamp(-1500.0, 10_000.0) };
            let share = |p: usize, d: f32| {
                let v = space(p, d * 100.0);
                if v < 0.0 { v } else { v / 100.0 }
            };
            let mut pieces: Vec<(Run, String)> = Vec::new();
            let mut at = start;
            while at < start + line.len() {
                let k = letters.partition_point(|e| e.0 <= at);
                let to = letters.get(k).map_or(usize::MAX, |e| e.0).min(start + line.len());
                let field = find(&letters, at).get(28).filter(|s| **s & 0x80 != 0 && line[at - start] == b'*').and_then(|_| self.fields.get(u32_at(find(&special, at), 20) as usize));
                if let Some(f) = field {
                    pieces.push((
                        run(at),
                        match f {
                            16 => number.to_string(),
                            1..=13 => super::ppt::today(*f - 1),
                            _ => String::new(),
                        },
                    ));
                    at = to;
                    continue;
                }
                pieces.push((run(at), codepage::decode(1252, &line[at - start..to - start]).replace('\u{B}', "\n")));
                at = to;
            }
            let end = run(start + line.len());
            let mark = e.get(6).copied().filter(|c| *c >= 32).map_or("•".to_string(), |c| codepage::decode(1252, &[c]));
            let l = Lines {
                align: ["l", "ctr", "r", "just"].get(e.get(28).copied().unwrap_or(0) as usize).copied().unwrap_or("l"),
                left: margin(0),
                first: margin(4) - margin(0),
                line: share(32, 1.0),
                before: share(36, 0.0),
                after: share(40, 0.0),
                bullet: e.first().is_some_and(|b| *b != 0).then(|| Bullet { text: mark, number: None, font: pieces.first().map_or(end.font.clone(), |p| p.0.font.clone()), color: None, size: 1.0 }),
                ..Default::default()
            };
            deck::paragraph(&mut s, &l, &pieces, &end);
            start += line.len() + 1;
        }
        s.push_str("</txBody>");
        Some(s)
    }
}
