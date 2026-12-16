//! Drawings of StarDraw and slides of StarImpress: records with a name of
//! four letters, a version and their length, nested as pages and objects
//! are.

use super::super::deck::{paragraph, Deck, Lines, Run};
use super::super::package::Package;
use super::super::word::{emu, hex};
use super::pool::{bytes_at, color, text, u16_at, u32_at, Pool, Set};
use std::fmt::Write;

/// Points to a hundredth of a millimetre.
const UNIT: f32 = 72.0 / 2540.0;

fn i32_at(d: &[u8], p: usize) -> f32 {
    u32_at(d, p) as i32 as f32
}

/// The next record from a place on: its name, what is in it, the place
/// after it.
fn record(d: &[u8], from: usize) -> Option<(&[u8], &[u8], usize)> {
    let mut p = from;
    loop {
        p += d.get(p..)?.windows(2).position(|w| w == b"Dr")?;
        let n = u32_at(d, p + 6) as usize;
        let name = d.get(p..p + 4)?;
        if n >= 10 && name[2..].iter().all(|c| c.is_ascii_alphabetic()) {
            if let Some(b) = d.get(p + 10..p.checked_add(n)?) {
                return Some((name, b, p + n));
            }
        }
        p += 2;
    }
}

fn records(d: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut p = 0;
    std::iter::from_fn(move || {
        let (n, b, next) = record(d, p)?;
        p = next;
        Some((n, b))
    })
}

struct Reader<'a> {
    pool: Pool<'a>,
    deck: Deck,
    /// The numbers of the sets of attributes of an object in this version,
    /// and of the colour of shadows.
    kinds: ([u16; 6], u16),
}

/// What is said of an object's look.
#[derive(Clone)]
struct Look {
    line: u16,
    width: f32,
    pen: [u8; 3],
    dash: Option<[f32; 3]>,
    /// Polygons at the ends, their width, and whether the end is in the
    /// middle of them.
    ends: [(Vec<(f32, f32)>, f32, bool); 2],
    fill: u16,
    paint: [u8; 3],
    gradient: Option<Gradient>,
    hatch: Option<(u16, [u8; 3], f32, f32)>,
    /// With its size, where it is laid like tiles.
    bitmap: Option<(String, f32)>,
    shadow: Option<([u8; 3], f32, f32)>,
}

#[derive(Clone)]
struct Gradient {
    kind: u16,
    colors: [[u8; 3]; 2],
    angle: f32,
    border: f32,
    center: (f32, f32),
}

impl Default for Look {
    fn default() -> Look {
        Look { line: 1, width: 0.0, pen: [0; 3], dash: None, ends: [(Vec::new(), 300.0, false), (Vec::new(), 300.0, false)], fill: 0, paint: [0, 184, 255], gradient: None, hatch: None, bitmap: None, shadow: None }
    }
}

impl<'a> Reader<'a> {
    fn look(&mut self, l: &mut Look, set: &Set<'a>) {
        let mut shadow = (false, [128u8; 3], 300.0, 300.0);
        for &(k, b) in set {
            // Named ones have their name and place in a palette first.
            let own = bytes_at(b, 0).map_or(b.len(), |n| n.1) + 4;
            let rest = b.get(own..).unwrap_or(&[]);
            let rgb = |p: usize| [0, 2, 4].map(|i| (u16_at(rest, p + i) >> 8) as u8);
            match k {
                10169 => l.line = u16_at(b, 0),
                10170 if rest.len() >= 20 => l.dash = Some([i32_at(rest, 6), i32_at(rest, 12), i32_at(rest, 16)]),
                10171 => l.width = i32_at(b, 0).clamp(0.0, 20_000.0),
                10172 => l.pen = color(rest, 0).unwrap_or([0; 3]),
                10173 | 10174 => l.ends[k as usize - 10173].0 = rest.get(4..).unwrap_or(&[]).chunks_exact(12).take(u32_at(rest, 0) as usize).map(|p| (i32_at(p, 0), i32_at(p, 4))).collect(),
                10175 | 10176 => l.ends[k as usize - 10175].1 = i32_at(b, 0),
                10177 | 10178 => l.ends[k as usize - 10177].2 = b.first() == Some(&1),
                10164 => l.fill = u16_at(b, 0),
                10165 => l.paint = color(rest, 0).unwrap_or([0; 3]),
                10166 if rest.len() >= 24 => l.gradient = Some(Gradient { kind: u16_at(rest, 0), colors: [rgb(2), rgb(8)], angle: i32_at(rest, 14) / 10.0, border: u16_at(rest, 18).min(99) as f32 / 100.0, center: (u16_at(rest, 20) as f32 / 100.0, u16_at(rest, 22) as f32 / 100.0) }),
                10167 if rest.len() >= 16 => l.hatch = Some((u16_at(rest, 0), rgb(2), i32_at(rest, 8), i32_at(rest, 12) / 10.0)),
                10168 => {
                    let d = rest.get(4..).unwrap_or(&[]);
                    if d.starts_with(b"BM") {
                        // Pixels to a metre.
                        let per = u32_at(d, 38) as f32;
                        let k = if (500.0..50_000.0).contains(&per) { 96.0 / 0.0254 / per } else { 1.0 };
                        l.bitmap = Some((self.deck.media(unpacked(d)), k));
                    } else if u16_at(rest, 2) == 1 && d.len() >= 128 {
                        // Eight by eight pixels of two colours.
                        let front = color(d, 128).unwrap_or([0; 3]);
                        let back = color(d, if u16_at(d, 128) & 0x8000 != 0 { 136 } else { 130 }).unwrap_or([255; 3]);
                        let mut b = [&b"BM"[..], &246u32.to_le_bytes(), &[0; 4], &54u32.to_le_bytes(), &40u32.to_le_bytes(), &8u32.to_le_bytes(), &8u32.to_le_bytes(), &[1, 0, 24, 0], &[0; 24]].concat();
                        for i in 0..64 {
                            let [r, g, c] = if u16_at(d, 2 * ((7 - i / 8) * 8 + i % 8)) != 0 { front } else { back };
                            b.extend([c, g, r]);
                        }
                        l.bitmap = Some((self.deck.media(b), 3.4));
                    }
                }
                // Shadows of objects.
                10299 => shadow.0 = b.first() == Some(&1),
                k if k == self.kinds.1 => shadow.1 = color(rest, 0).unwrap_or([128; 3]),
                k if k == self.kinds.1 + 1 => shadow.2 = i32_at(b, 0),
                k if k == self.kinds.1 + 2 => shadow.3 = i32_at(b, 0),
                _ => {}
            }
        }
        if shadow.0 {
            l.shadow = Some((shadow.1, shadow.2, shadow.3));
        }
    }

    /// An object, as shapes of DrawingML.
    fn object(&mut self, b: &[u8], master: bool, out: &mut String, depth: u32) {
        if !b.starts_with(b"SVDr") || depth > 20 {
            return;
        }
        let kind = u16_at(b, 4);
        let mut parts: Vec<&[u8]> = Vec::new();
        let mut p = 6;
        while let Some(r) = b.get(p + 4..p + u32_at(b, p) as usize) {
            parts.push(r);
            p += r.len() + 4;
        }
        let Some(base) = parts.first().filter(|b| b.len() >= 16) else { return };
        let rect = |b: &[u8], p: usize| [0, 4, 8, 12].map(|i| i32_at(b, p + i));
        let around = rect(base, 0);
        // A group has its objects after it.
        if kind == 1 {
            for (n, b) in records(b).filter(|r| r.0 == b"DrOb" || r.0 == b"DrOL") {
                if n == b"DrOb" {
                    self.object(b, master, out, depth + 1);
                } else {
                    records(b).filter(|r| r.0 == b"DrOb").for_each(|r| self.object(r.1, master, out, depth + 1));
                }
            }
            return;
        }
        // Places for text and pictures of pages are not drawn themselves.
        if !matches!(kind, 2..=16 | 20 | 21 | 24 | 25 | 29) || master && matches!(kind, 20 | 21) {
            return;
        }
        let mut l = Look::default();
        let usual: Set = self.pool.usual.iter().map(|(k, v)| (*k, *v)).collect();
        self.look(&mut l, &usual);
        let mut own: Set = Vec::new();
        let mut back = false;
        if let Some(a) = parts.get(1) {
            // Sets of attributes, then the style.
            if let Some((n, _)) = bytes_at(a, 12) {
                let n = text(n, self.pool.set);
                back = master && n.ends_with("~Hintergrund");
                own.extend(self.pool.whole(&n, 0));
            }
            for (i, which) in self.kinds.0.into_iter().enumerate() {
                let Some(&(_, _, list)) = self.pool.items.get(&(which, u16_at(a, 2 * i))) else { continue };
                own.extend(self.pool.refs(list, 0).0);
            }
        }
        self.look(&mut l, &own);
        if back {
            // The ground of the page has no edge.
            l.line = 0;
        }
        match kind {
            3 | 4..=7 | 16 | 20 | 21 | 25 => self.boxed(kind, &parts, around, &l, &own, out),
            29 => {
                if let Some(m) = parts.iter().rev().find(|p| p.len() >= 17) {
                    self.measure([(i32_at(m, 0), i32_at(m, 4)), (i32_at(m, 8), i32_at(m, 12))], &l, out);
                }
            }
            _ => {
                if let Some(lines) = parts.iter().skip(2).map(|r| polygons(r, kind)).find(|l| !l.is_empty()) {
                    self.path(&lines, matches!(kind, 8 | 11 | 13), &l, out);
                }
            }
        }
    }

    fn pen(&self, l: &Look) -> String {
        if l.line == 0 {
            return "<ln><noFill/></ln>".into();
        }
        let mut s = format!("<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill>", emu((l.width * UNIT).max(0.25)), hex(l.pen));
        if let Some([dot, dash, gap]) = l.dash.filter(|_| l.line == 2) {
            let w = l.width.max(10.0);
            let part = |v: f32| ((v.max(1.0) / w) * 100_000.0) as i64;
            let _ = write!(s, "<custDash><ds d=\"{}\" sp=\"{}\"/><ds d=\"{}\" sp=\"{}\"/></custDash>", part(dot), part(gap), part(dash), part(gap));
        }
        s + "</ln>"
    }

    fn fill(&self, l: &Look) -> String {
        match l.fill {
            1 => format!("<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(l.paint)),
            2 => match &l.gradient {
                Some(g) => gradient(g),
                None => "<noFill/>".into(),
            },
            4 => match &l.bitmap {
                Some((id, k)) => format!("<blipFill><blip r:embed=\"{id}\"/><tile sx=\"{0}\" sy=\"{0}\"/></blipFill>", (k * 100_000.0) as i32),
                None => "<solidFill><srgbClr val=\"FFFFFF\"/></solidFill>".into(),
            },
            _ => "<noFill/>".into(),
        }
    }

    /// Boxes, ellipses and text.
    fn boxed(&mut self, kind: u16, parts: &[&[u8]], around: [f32; 4], l: &Look, own: &Set, out: &mut String) {
        let t = parts.get(2).copied().unwrap_or(&[]);
        let has = t.len() >= 26;
        let [x0, y0, x1, y1] = if has { [1, 5, 9, 13].map(|p| i32_at(t, p)) } else { around };
        let (w, h) = ((x1 - x0).abs(), (y1 - y0).abs());
        let turn = if has { i32_at(t, 17) / 100.0 } else { 0.0 };
        // It turns about its corner, shapes of DrawingML about their middle.
        let (sin, cos) = (-turn).to_radians().sin_cos();
        let mid = (x0.min(x1) + w / 2.0 * cos - h / 2.0 * sin, y0.min(y1) + w / 2.0 * sin + h / 2.0 * cos);
        let place = format!("<xfrm rot=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>", (-turn * 60_000.0) as i64, emu((mid.0 - w / 2.0) * UNIT), emu((mid.1 - h / 2.0) * UNIT), emu(w * UNIT), emu(h * UNIT));
        let shape = match kind {
            4 => "<prstGeom prst=\"ellipse\"/>".to_string(),
            5..=7 => {
                // From one angle to another, against the clock.
                let a = parts.iter().skip(3).find(|p| p.len() >= 8).map_or([0.0; 2], |p| [i32_at(p, 0), i32_at(p, 4)].map(|v| ((360.0 - v / 100.0).rem_euclid(360.0) * 60_000.0) as i64 as f32));
                format!("<prstGeom prst=\"{}\"><avLst><gd name=\"adj1\" fmla=\"val {}\"/><gd name=\"adj2\" fmla=\"val {}\"/></avLst></prstGeom>", ["pie", "arc", "chord"][kind as usize - 5], a[1], a[0])
            }
            _ => "<prstGeom prst=\"rect\"/>".into(),
        };
        if let Some((c, dx, dy)) = l.shadow.filter(|_| l.fill != 0) {
            let _ = write!(out, "<sp><spPr><xfrm rot=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>{shape}<solidFill><srgbClr val=\"{}\"/></solidFill><ln><noFill/></ln></spPr></sp>", (-turn * 60_000.0) as i64, emu((mid.0 - w / 2.0 + dx) * UNIT), emu((mid.1 - h / 2.0 + dy) * UNIT), emu(w * UNIT), emu(h * UNIT), hex(c));
        }
        if let (3, Some(hatch)) = (l.fill, l.hatch) {
            hatched(hatch, [x0.min(x1), y0.min(y1), w, h], out);
        }
        let body = if has && t.get(25) == Some(&1) { self.words(t.get(26..).unwrap_or(&[]), own) } else { String::new() };
        let anchor = if matches!(kind, 16 | 20 | 21) { "t" } else { "ctr" };
        let _ = write!(out, "<sp><spPr>{place}{shape}{}{}</spPr>", self.fill(l), self.pen(l));
        if !body.is_empty() {
            let _ = write!(out, "<txBody><bodyPr anchor=\"{anchor}\" lIns=\"{}\" rIns=\"{}\" tIns=\"{}\" bIns=\"{}\"/>{body}</txBody>", emu(250.0 * UNIT), emu(250.0 * UNIT), emu(125.0 * UNIT), emu(125.0 * UNIT));
        }
        out.push_str("</sp>");
    }

    /// The paragraphs of a text.
    fn words(&self, d: &[u8], own: &Set) -> String {
        let Some(at) = d.windows(4).position(|w| w == b"\x78\x56\x34\x42") else { return String::new() };
        let d = d.get(at + 10..).unwrap_or(&[]);
        // With a pool of its own it would start with that.
        if d.get(2) != Some(&0) {
            return String::new();
        }
        let mut s = String::new();
        let set = u16_at(d, 3);
        let mut p = 7;
        for _ in 0..u16_at(d, 5).min(5000) {
            let Some((t, q)) = bytes_at(d, p) else { break };
            let Some((style, q)) = bytes_at(d, q) else { break };
            let (mut r, mut line) = (Run { font: "Times New Roman".into(), size: 24.0, ..Run::default() }, Lines::default());
            let (more, q) = self.pool.refs(d, q + 2);
            for (k, b) in own.iter().copied().chain(self.pool.whole(&text(style, self.pool.set), 0)).chain(more) {
                apply(k, b, &mut r, &mut line, self.pool.set);
            }
            // Parts that look other than the rest.
            let n = u16_at(d, q) as usize;
            let marks: Vec<&[u8]> = d.get(q + 2..).unwrap_or(&[]).chunks_exact(8).take(n).collect();
            let shown = text(t, set);
            let chars: Vec<char> = shown.chars().collect();
            let mut runs: Vec<(Run, String)> = Vec::new();
            for (i, c) in chars.iter().enumerate() {
                let mut own = r.clone();
                for m in marks.iter().filter(|m| (u16_at(m, 4) as usize) <= i && i < u16_at(m, 6) as usize) {
                    if let Some((k, _, b)) = self.pool.items.get(&(u16_at(m, 0), u16_at(m, 2))) {
                        apply(*k, b, &mut own, &mut Lines::default(), self.pool.set);
                    }
                }
                match runs.last_mut() {
                    Some(l) if l.0 == own => l.1.push(*c),
                    _ => runs.push((own, c.to_string())),
                }
            }
            paragraph(&mut s, &line, &runs, &r);
            p = q + 2 + 8 * n;
        }
        s
    }

    fn path(&mut self, lines: &[Vec<(f32, f32, bool)>], closed: bool, l: &Look, out: &mut String) {
        let all = || lines.iter().flatten();
        let (x0, y0) = all().fold((f32::MAX, f32::MAX), |a, p| (a.0.min(p.0), a.1.min(p.1)));
        let (x1, y1) = all().fold((f32::MIN, f32::MIN), |a, p| (a.0.max(p.0), a.1.max(p.1)));
        let (w, h) = (x1 - x0, y1 - y0);
        let _ = write!(out, "<sp><spPr><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><custGeom><pathLst><path w=\"{}\" h=\"{}\">", emu(x0 * UNIT), emu(y0 * UNIT), emu(w * UNIT), emu(h * UNIT), w as i64, h as i64);
        for line in lines {
            let pt = |p: &(f32, f32, bool)| format!("<pt x=\"{}\" y=\"{}\"/>", (p.0 - x0) as i64, (p.1 - y0) as i64);
            let mut i = 1;
            let _ = write!(out, "<moveTo>{}</moveTo>", pt(&line[0]));
            while i < line.len() {
                if line[i].2 && i + 2 < line.len() {
                    let _ = write!(out, "<cubicBezTo>{}{}{}</cubicBezTo>", pt(&line[i]), pt(&line[i + 1]), pt(&line[i + 2]));
                    i += 3;
                } else {
                    let _ = write!(out, "<lnTo>{}</lnTo>", pt(&line[i]));
                    i += 1;
                }
            }
            if closed {
                out.push_str("<close/>");
            }
        }
        let fill = if closed { self.fill(l) } else { "<noFill/>".into() };
        let _ = write!(out, "</path></pathLst></custGeom>{fill}{}</spPr></sp>", self.pen(l));
        if closed || l.line == 0 {
            return;
        }
        for line in lines.iter().filter(|l| l.len() > 1) {
            let n = line.len();
            for (end, tip, from) in [(&l.ends[0], line[0], line[1]), (&l.ends[1], line[n - 1], line[n - 2])] {
                self.tip(end, tip, from, l.pen, out);
            }
        }
    }

    /// The polygon at an end of a line.
    fn tip(&self, (shape, width, centered): &(Vec<(f32, f32)>, f32, bool), tip: (f32, f32, bool), from: (f32, f32, bool), pen: [u8; 3], out: &mut String) {
        let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
        let long = dx.hypot(dy);
        if shape.len() < 3 || long < 1.0 || *width <= 0.0 {
            return;
        }
        let side = |f: fn(f32, f32) -> f32, s: f32, k: fn(&(f32, f32)) -> f32| shape.iter().map(k).fold(s, f);
        let (a, b) = (side(f32::min, f32::MAX, |p| p.0), side(f32::max, f32::MIN, |p| p.0));
        let (c, d) = (side(f32::min, f32::MAX, |p| p.1), side(f32::max, f32::MIN, |p| p.1));
        let k = width / (b - a).max(1.0);
        let (ux, uy) = (dx / long, dy / long);
        let top = if *centered { (c + d) / 2.0 } else { c };
        // Its top points away from the line.
        let at: Vec<(f32, f32, bool)> = shape.iter().map(|p| {
            let (x, y) = ((p.0 - (a + b) / 2.0) * k, (p.1 - top) * k);
            (tip.0 - uy * x - ux * y, tip.1 + ux * x - uy * y, false)
        }).collect();
        let mut own = String::new();
        let l = Look { line: 0, fill: 1, paint: pen, ..Look::default() };
        Reader { pool: Pool::default(), deck: Deck::new(1.0, 1.0), kinds: ([0; 6], 0) }.path(&[at], true, &l, &mut own);
        out.push_str(&own);
    }

    /// A dimension line, with the distance that it measures.
    fn measure(&mut self, [a, b]: [(f32, f32); 2], l: &Look, out: &mut String) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let long = dx.hypot(dy);
        if long < 1.0 {
            return;
        }
        let (nx, ny) = (dy / long, -dx / long);
        let off = |p: (f32, f32), d: f32| (p.0 + nx * d, p.1 + ny * d, false);
        let mut thin = l.clone();
        thin.ends = Look::default().ends;
        for p in [a, b] {
            self.path(&[vec![off(p, 100.0), off(p, 1000.0)]], false, &thin, out);
        }
        self.path(&[vec![off(a, 800.0), off(b, 800.0)]], false, l, out);
        let mid = off(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), 1150.0);
        let mut words = String::new();
        paragraph(&mut words, &Lines { align: "ctr", ..Lines::default() }, &[(Run { size: 10.0, ..Run::default() }, format!("{:.2} \"", long / 2540.0))], &Run::default());
        let turn = dy.atan2(dx).to_degrees();
        let turn = if turn.abs() > 90.0 { turn + 180.0 } else { turn };
        let _ = write!(out, "<sp><spPr><xfrm rot=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr><txBody><bodyPr anchor=\"ctr\" wrap=\"none\" lIns=\"0\" rIns=\"0\" tIns=\"0\" bIns=\"0\"/>{words}</txBody></sp>", (turn * 60_000.0) as i64, emu((mid.0 - 1500.0) * UNIT), emu((mid.1 - 250.0) * UNIT), emu(3000.0 * UNIT), emu(500.0 * UNIT));
    }
}

fn apply(k: u16, b: &[u8], r: &mut Run, p: &mut Lines, set: u16) {
    let byte = |i: usize| b.get(i).copied().unwrap_or(0);
    let mm = |i: usize| u16_at(b, i) as i16 as f32 * UNIT;
    match k {
        10007 => {
            if let Some((n, _)) = bytes_at(b, 3) {
                r.font = text(n, set).split(';').next().unwrap_or("").into();
            }
        }
        // In hundredths of a millimetre here.
        10015 if u16_at(b, 0) > 0 => r.size = u16_at(b, 0) as f32 * UNIT,
        10009 => r.bold = byte(0) >= 7,
        10008 => r.italic = byte(0) != 0,
        10014 => r.underline = byte(0) != 0,
        10013 => r.strike = byte(0) != 0,
        10017 => r.color = color(b, 0),
        10021 => r.rise = u16_at(b, 1) as i16 as f32 / 100.0,
        10027 => p.align = ["l", "r", "just", "ctr"].get(byte(0) as usize).copied().unwrap_or("l"),
        10048 if b.len() >= 10 => (p.left, p.right, p.first) = (mm(0), mm(4), mm(8)),
        10049 if b.len() >= 8 => (p.before, p.after) = (-mm(0), -mm(4)),
        _ => {}
    }
}

/// The lines of an object, with which of their points are for curves.
fn polygons(r: &[u8], kind: u16) -> Vec<Vec<(f32, f32, bool)>> {
    let points = |p: usize, n: usize| -> Option<Vec<(f32, f32)>> {
        let b = r.get(p..p + 8 * n)?;
        Some(b.chunks_exact(8).map(|b| (i32_at(b, 0), i32_at(b, 4))).collect())
    };
    let good = |v: &Vec<(f32, f32)>| v.len() >= 2 && v.iter().all(|p| p.0.abs() < 1e6 && p.1.abs() < 1e6);
    // How many lines, then how many points in each; curves have a byte for
    // each point after them.
    for head in [0, 4] {
        let count = u16_at(r, head) as usize;
        if count == 0 || count > 2000 {
            continue;
        }
        for flags in if kind >= 10 { [1, 0] } else { [0, 1] } {
            let mut p = head + 2;
            let mut all = Vec::new();
            for _ in 0..count {
                let n = u16_at(r, p) as usize;
                let Some(v) = points(p + 2, n).filter(good) else { break };
                p += 2 + 8 * n;
                let marks = r.get(p..p + flags * n).unwrap_or(&[]);
                p += flags * n;
                all.push(v.into_iter().enumerate().map(|(i, q)| (q.0, q.1, marks.get(i) == Some(&2))).collect::<Vec<_>>());
            }
            if all.len() == count && p == r.len() {
                return all;
            }
        }
    }
    Vec::new()
}

fn gradient(g: &Gradient) -> String {
    let [a, b] = g.colors;
    let stop = |s: &mut String, at: f32, c: [u8; 3]| s.push_str(&format!("<gs pos=\"{}\"><srgbClr val=\"{}\"/></gs>", (at.clamp(0.0, 1.0) * 100_000.0) as i32, hex(c)));
    let mut s = String::from("<gradFill><gsLst>");
    let end = match g.kind {
        0 | 1 => {
            if g.kind == 0 {
                stop(&mut s, 0.0, a);
                stop(&mut s, g.border, a);
                stop(&mut s, 1.0, b);
            } else {
                // The same from the middle to both sides.
                for (at, c) in [(0.0, a), (g.border / 2.0, a), (0.5, b), (1.0 - g.border / 2.0, a), (1.0, a)] {
                    stop(&mut s, at, c);
                }
            }
            format!("<lin ang=\"{}\" scaled=\"0\"/>", ((90.0 - g.angle).rem_euclid(360.0) * 60_000.0) as i64)
        }
        k => {
            // A circle of the box, whose middle may be anywhere; paths of
            // DrawingML go to the farthest corner.
            let (x, y) = g.center;
            let far = if k <= 3 { (x.max(1.0 - x) + y.max(1.0 - y)) / 2.0 } else { x.max(1.0 - x).max(y.max(1.0 - y)) };
            let at = 0.5 * (1.0 - g.border) / far.max(0.5);
            stop(&mut s, 0.0, b);
            stop(&mut s, at, a);
            stop(&mut s, 1.0, a);
            let part = |v: f32| (v * 100_000.0) as i32;
            format!("<path path=\"{}\"><fillToRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/></path>", if k <= 3 { "circle" } else { "rect" }, part(x), part(y), part(1.0 - x), part(1.0 - y))
        }
    };
    s + "</gsLst>" + &end + "</gradFill>"
}

/// Lines over a box: one way, two or three.
fn hatched((kind, c, dist, angle): (u16, [u8; 3], f32, f32), [x, y, w, h]: [f32; 4], out: &mut String) {
    let mut path = String::new();
    let dist = dist.max(w.max(h) / 2000.0).max(5.0);
    for a in [0.0, 90.0, 45.0].iter().take(kind as usize + 1) {
        let (sin, cos) = (angle + a).to_radians().sin_cos();
        // Along the line, and from one to the next.
        let (d, n) = ((cos, -sin), (sin, cos));
        let reach = (w.abs() * n.0.abs() + h.abs() * n.1.abs()) / 2.0;
        let mut at = -(reach / dist).floor() * dist;
        while at <= reach {
            let (px, py) = (w / 2.0 + n.0 * at, h / 2.0 + n.1 * at);
            let (mut t0, mut t1) = (f32::MIN, f32::MAX);
            for (p, d, m) in [(px, d.0, w), (py, d.1, h)] {
                if d.abs() > 1e-4 {
                    let (a, b) = (-p / d, (m - p) / d);
                    (t0, t1) = (t0.max(a.min(b)), t1.min(a.max(b)));
                }
            }
            if t0 < t1 {
                let _ = write!(path, "<moveTo><pt x=\"{}\" y=\"{}\"/></moveTo><lnTo><pt x=\"{}\" y=\"{}\"/></lnTo>", (px + d.0 * t0) as i64, (py + d.1 * t0) as i64, (px + d.0 * t1) as i64, (py + d.1 * t1) as i64);
            }
            at += dist;
        }
    }
    let _ = write!(out, "<sp><spPr><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><custGeom><pathLst><path w=\"{}\" h=\"{}\">{path}</path></pathLst></custGeom><noFill/><ln w=\"3175\"><solidFill><srgbClr val=\"{}\"/></solidFill></ln></spPr></sp>", emu(x * UNIT), emu(y * UNIT), emu(w * UNIT), emu(h * UNIT), w as i64, h as i64, hex(c));
}

/// A bitmap without the compression that the suite has for itself.
fn unpacked(d: &[u8]) -> Vec<u8> {
    let head = u32_at(d, 14) as usize;
    if u32_at(d, 30) != 0x0100_4453 || head != 40 {
        return d.to_vec();
    }
    // The sizes are before the data, then the true compression.
    let colors = match u16_at(d, 28) {
        n @ 1..=8 => match u32_at(d, 46) as usize {
            0 => 1 << n,
            c => c.min(256),
        },
        _ => 0,
    };
    let size = u32_at(d, 58) as usize;
    let Some(body) = d.get(66..).filter(|_| size < 1 << 28) else { return d.to_vec() };
    let (all, _) = crate::filter::inflate::zlib_decode(body, size);
    let mut out = d[..54].to_vec();
    out[30..34].copy_from_slice(&d[62..66]);
    out[10..14].copy_from_slice(&(54 + 4 * colors as u32).to_le_bytes());
    out.extend(all);
    let n = out.len() as u32;
    out[2..6].copy_from_slice(&n.to_le_bytes());
    out
}

struct Sheet<'a> {
    size: (f32, f32),
    /// The number of its master.
    master: Option<usize>,
    body: &'a [u8],
}

pub fn read(d: &[u8], styles: &[u8]) -> Option<Package> {
    let (name, model, _) = record(d, 0)?;
    if name != b"DrMd" {
        return None;
    }
    let pool = Pool::read(styles);
    let sheet = |b: &'_ [u8]| {
        // Its size is behind the mark of who made it.
        let at = b.windows(4).position(|w| w == b"JoeM").map_or(10, |p| p + 8);
        let (w, h) = (i32_at(b, at), i32_at(b, at + 4));
        let master = records(b).find(|r| r.0 == b"DrML").and_then(|m| records(m.1).find(|r| r.0 == b"DrMD").map(|r| u16_at(r.1, 0) as usize));
        ((w, h), master)
    };
    let (mut masters, mut pages) = (Vec::new(), Vec::new());
    for (n, b) in records(model) {
        let (size, master) = sheet(b);
        match n {
            b"DrMP" => masters.push(Sheet { size, master, body: b }),
            b"DrPg" => pages.push(Sheet { size, master, body: b }),
            _ => {}
        }
    }
    // First the handout, then each page with its notes.
    let shown: Vec<Sheet> = if pages.len() >= 3 && pages.len() % 2 == 1 { pages.into_iter().skip(1).step_by(2).collect() } else { pages };
    let first = shown.first()?;
    let fits = |v: f32| (100.0..500_000.0).contains(&v);
    let usual = if fits(first.size.0) && fits(first.size.1) { first.size } else { (21_000.0, 29_700.0) };
    let new = pool.items.keys().any(|k| k.0 == 1047);
    let kinds = if new { ([1017, 1047, 1066, 1079, 1096, 1126], 1068) } else { ([1017, 1030, 1049, 1062, 1079, 1093], 1051) };
    let mut r = Reader { pool, deck: Deck::new(usual.0 * UNIT, usual.1 * UNIT), kinds };
    for p in shown.iter().take(5000) {
        let mut s = String::new();
        if let Some(m) = p.master.and_then(|m| masters.get(m)) {
            records(m.body).filter(|r| r.0 == b"DrOb").for_each(|o| r.object(o.1, true, &mut s, 0));
        }
        records(p.body).filter(|r| r.0 == b"DrOb").for_each(|o| r.object(o.1, false, &mut s, 0));
        let size = Some(p.size).filter(|s| *s != usual && fits(s.0) && fits(s.1)).map(|s| (s.0 * UNIT, s.1 * UNIT));
        r.deck.page("", &s, size, true);
    }
    Some(r.deck.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_fills() {
        let num = |v: &[i32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let line = [&[1, 0, 2, 0][..], &num(&[5, 6, 70, -8])].concat();
        assert_eq!(polygons(&line, 2), [vec![(5.0, 6.0, false), (70.0, -8.0, false)]]);
        assert!((0..line.len()).all(|n| polygons(&line[..n], 2).is_empty()));
        let g = Gradient { kind: 0, colors: [[255, 0, 0], [0, 0, 255]], angle: 0.0, border: 0.0, center: (0.5, 0.5) };
        assert!(gradient(&g).contains("ang=\"5400000\""));
        let mut s = String::new();
        hatched((0, [0; 3], 100.0, 0.0), [0.0, 0.0, 1000.0, 1000.0], &mut s);
        assert_eq!(s.matches("<lnTo>").count(), 11);
        // A bitmap in the suite's own compression.
        let mut b = [&b"BM"[..], &num(&[0, 0, 54, 40, 1, 1]), &[1, 0, 24, 0], &num(&[0x0100_4453, 4, 0, 0, 0, 0])].concat();
        let body = crate::filter::deflate::zlib_encode(&[1, 2, 3, 0], 6);
        b.extend([num(&[body.len() as i32, 4, 0]), body].concat());
        assert_eq!(&unpacked(&b)[54..], [1, 2, 3, 0]);
        (0..b.len()).for_each(|n| drop(unpacked(&b[..n])));
    }
}
