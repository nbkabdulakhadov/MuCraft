//! Visio's binary drawings (`.vsd`, `.vss`, `.vst`) of versions 5 to 2010.
//!
//! The stream is a tree of pointers to (mostly packed) parts: colours, fonts,
//! styles, masters and pages. The last three hold records, one after another,
//! which say the same as the cells of the XML formats; so they are turned into
//! the shapes of [`super::visio`] and drawn there.

use super::cfb::{is_cfb, Cfb};
use super::package::Package;
use super::visio::{bitmap, page_of, Drawing, Line, Piece, Section, Shape};
use crate::error::{Error, Result};
use crate::util::codepage;
use std::collections::HashMap;

/// Parts that one file may have, so that broken ones come to an end.
const MOST: usize = 200_000;

/// Little-endian numbers at a place, zero past the end.
#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn get<const N: usize>(&self, at: usize) -> [u8; N] {
        self.0.get(at..at.saturating_add(N)).and_then(|b| b.try_into().ok()).unwrap_or([0; N])
    }
    fn u8(&self, at: usize) -> u8 {
        self.get::<1>(at)[0]
    }
    fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.get(at))
    }
    fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.get(at))
    }
    fn f64(&self, at: usize) -> f64 {
        Some(f64::from_le_bytes(self.get(at))).filter(|v| v.is_finite()).unwrap_or(0.0)
    }
    fn from(&self, at: usize) -> &'a [u8] {
        self.0.get(at..).unwrap_or(&[])
    }
}

#[derive(Clone, Copy, Debug)]
struct Pointer {
    kind: u32,
    at: usize,
    len: usize,
    format: u16,
}

/// A part of the file: its bytes, and how many of them come before what it
/// holds (the size, when it was packed).
struct Part {
    data: Vec<u8>,
    skip: usize,
}

struct File<'a> {
    d: &'a [u8],
    version: u8,
}

/// Undoes the packing: runs of bytes that are in the last 4096 already.
fn unpack(d: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(d.len() * 3);
    let mut i = 0;
    while i < d.len() {
        let flags = d[i];
        i += 1;
        for b in 0..8 {
            if i >= d.len() {
                break;
            }
            if flags >> b & 1 == 1 {
                out.push(d[i]);
                i += 1;
                continue;
            }
            let Some(&hi) = d.get(i + 1) else { return out };
            let place = d[i] as usize | (hi as usize & 0xF0) << 4;
            i += 2;
            // Places in the window count from 18 before its start.
            let here = out.len();
            let back = here.wrapping_sub(place + 18) & 4095;
            let back = if back == 0 { 4096 } else { back };
            for k in 0..(hi as usize & 15) + 3 {
                let v = if back <= here + k { out[here + k - back] } else { 0 };
                out.push(v);
            }
        }
    }
    out
}

impl<'a> File<'a> {
    fn pointer(&self, d: &[u8], at: usize) -> Pointer {
        let b = Bytes(d);
        if self.version >= 6 {
            Pointer { kind: b.u32(at), at: b.u32(at + 8) as usize, len: b.u32(at + 12) as usize, format: b.u16(at + 16) }
        } else {
            Pointer { kind: b.u16(at) as u32, at: b.u32(at + 8) as usize, len: b.u32(at + 12) as usize, format: b.u16(at + 2) }
        }
    }

    fn part(&self, p: &Pointer) -> Part {
        let end = p.at.saturating_add(p.len).min(self.d.len());
        let raw = self.d.get(p.at..end).unwrap_or(&[]);
        if p.format & 2 != 0 {
            Part { data: unpack(raw), skip: 4 }
        } else {
            Part { data: raw.to_vec(), skip: 0 }
        }
    }

    /// The parts that a part points to, by their numbers.
    /// The order in which a part wants those it points to, where it says so.
    fn order(&self, part: &Part) -> Vec<u32> {
        let b = Bytes(&part.data);
        if self.version >= 6 {
            let at = (b.u32(part.skip) as usize).saturating_add(part.skip);
            let from = at.saturating_add(8).saturating_add((b.u32(at) as usize).saturating_mul(18));
            let n = (b.u32(at.saturating_sub(4)) as usize).min(part.data.len() / 4);
            return (0..n).filter(|i| from + 4 * i + 4 <= part.data.len()).map(|i| b.u32(from + 4 * i)).collect();
        }
        Vec::new()
    }

    fn pointers(&self, p: &Pointer, part: &Part) -> Vec<(u32, Pointer)> {
        if p.format >> 4 != 5 {
            return Vec::new();
        }
        let b = Bytes(&part.data);
        let (n, from, size) = if self.version >= 6 {
            let at = (b.u32(part.skip) as usize).saturating_add(part.skip);
            (b.u32(at) as usize, at.saturating_add(8), 18)
        } else {
            let at = part.skip + match p.kind {
                0x1D | 0x4E => 30,
                0x1E => 54,
                0x14 => 130,
                _ => 10,
            };
            (b.u16(at) as usize, at + 2, 16)
        };
        let n = n.min(part.data.len().saturating_sub(from) / size);
        (0..n).map(|i| (i as u32, self.pointer(&part.data, from + i * size))).filter(|(_, p)| p.kind != 0 && p.len > 0).collect()
    }

    /// The records of a part.
    fn records(&self, d: &[u8], f: &mut dyn FnMut(Record)) {
        let b = Bytes(d);
        let mut at = 0;
        while at < d.len() {
            if self.version < 6 {
                if at + 12 > d.len() {
                    return;
                }
                let (kind, id, level, list, len) = (b.u16(at) as u32, b.u16(at + 2) as u32, b.u8(at + 4), b.u16(at + 6), b.u32(at + 8) as usize);
                at += 12;
                let Some(data) = d.get(at..at.saturating_add(len)) else { return };
                at += len;
                f(Record { kind, id, level, data, order: Vec::new() });
                if !(0x64..=0x71).contains(&kind) || list != 0 || len < 8 {
                    continue;
                }
                // Blocks of small records, which a list at the end points to.
                let b = Bytes(data);
                let (n, end) = (b.u16(len - 4) as usize, b.u16(len - 2) as usize);
                let entry = |i: usize| (len - 4).checked_sub(4 * (i + 1)).map(|e| (b.u16(e) as u32, b.u16(e + 2) as usize));
                for i in 0..n {
                    let Some((kind, from)) = entry(i) else { break };
                    let to = if i + 1 < n { entry(i + 1).map_or(end, |e| e.1) } else { end };
                    if let Some(data) = data.get(from.next_multiple_of(4)..to.min(len)) {
                        f(Record { kind, id: i as u32, level: level + 1, data, order: Vec::new() });
                    }
                }
                continue;
            }
            // Zeros may lie between records.
            if d[at] == 0 {
                at += 1;
                continue;
            }
            if at + 19 > d.len() {
                return;
            }
            let (kind, id, list, len, level, mark) = (b.u32(at), b.u32(at + 4), b.u32(at + 8), b.u32(at + 12) as usize, b.u16(at + 16), b.u8(at + 18));
            at += 19;
            let Some(data) = d.get(at..at.saturating_add(len)) else { return };
            // Lists say in which order their records count.
            let order = if (0x64..=0x71).contains(&kind) && list != 0 {
                let n = (b.u32(at + 20) as usize).min(d.len() / 4);
                d.get(at + 32..at + 32 + 4 * n).unwrap_or(&[]).chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
            } else {
                Vec::new()
            };
            f(Record { kind, id, level: level as u8, data, order });
            let mut after = if list != 0 || matches!(kind, 0x2C | 0x65 | 0x66 | 0x69 | 0x6A | 0x6B | 0x70 | 0x71) { 8 } else { 0 };
            if self.version > 6 {
                let word = list != 0 || level == 2 && (mark == 0x55 || mark == 0x54 && kind == 0xAA) || level == 3 && mark != 0x50 && mark != 0x54;
                if word || after == 8 && matches!(kind, 0x65 | 0x66 | 0x69..=0x6B | 0x71) || matches!(kind, 0x64 | 0x6F | 0x92 | 0xA9 | 0xB4 | 0xB6 | 0xB9 | 0xC7) {
                    after += 4;
                }
            }
            if matches!(kind, 0x1F | 0xC9 | 0x2D | 0xD1) {
                after = 0;
            }
            at += len + after;
        }
    }
}

struct Record<'a> {
    kind: u32,
    id: u32,
    level: u8,
    data: &'a [u8],
    order: Vec<u32>,
}

/// Puts what has numbers in the order of a list of them; the rest after it.
fn sorted<T>(mut v: Vec<(u32, T)>, order: &[u32]) -> Vec<(u32, T)> {
    let place: HashMap<u32, usize> = order.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    v.sort_by_key(|x| place.get(&x.0).copied().unwrap_or(usize::MAX));
    v
}

/// The number of "none" in references.
const NONE: u32 = u32::MAX;

/// Reads records into shapes.
struct Reader<'f> {
    version: u8,
    /// Code pages of the fonts, for text that is not Unicode.
    pages: &'f HashMap<u32, u16>,
    colors: &'f [[u8; 3]],
    shapes: Vec<Raw>,
    /// The unit that the page measures in.
    unit: u8,
    /// Curves' points, by the numbers of their records.
    points: HashMap<u32, Vec<u8>>,
}

#[derive(Default)]
struct Raw {
    shape: Shape,
    kind: u32,
    parent: u32,
    /// Members in their order.
    order: Vec<(u32, u32)>,
    /// The order of members, and of the rows of sections.
    members: Vec<u32>,
    rows: Vec<(&'static str, u32, Vec<u32>)>,
    geometry: u32,
    names: HashMap<u32, String>,
    text: Option<Vec<u8>>,
    /// Characters that the rows of formats are for.
    chars: Vec<(u32, (usize, u32))>,
    paras: Vec<(u32, (usize, u32))>,
    fields: Vec<(u32, Vec<u8>)>,
    layers: Option<Vec<u8>>,
    object: Vec<u8>,
    /// Kind and extents of a metafile.
    foreign: Option<(u16, f64, f64)>,
}

fn num(v: f64) -> String {
    format!("{v}")
}

impl Reader<'_> {
    fn decode(&self, d: &[u8], page: u16) -> String {
        if self.version > 6 {
            let u: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&u)
        } else {
            codepage::decode(page, d)
        }
    }

    fn record(&mut self, r: &Record, stream: Option<u32>) {
        let (b, new) = (Bytes(r.data), self.version >= 6);
        if matches!(r.kind, 0x46..=0x4E) && r.level <= 1 {
            let mut s = Raw { kind: r.kind, ..Raw::default() };
            let id = if r.id == NONE || r.id == 0xFFFF && !new { stream.unwrap_or(0) } else { r.id };
            let some = |v: u32| Some(v).filter(|v| *v != NONE && (new || *v != 0xFFFF));
            let at = |i: usize| some(if new { b.u32(10 + 8 * i) } else { b.u16([2, 6, 8, 10, 12, 14][i]) as u32 });
            s.parent = at(0).unwrap_or(0);
            s.shape = Shape { id, master: at(1), master_shape: at(2), styles: [at(3), at(4), at(5)], group: r.kind == 0x47, whole: true, ..Shape::default() };
            self.shapes.push(s);
            return;
        }
        if r.kind == 0xD1 {
            self.points.insert(r.id, r.data.to_vec());
            return;
        }
        let version = self.version;
        let palette = self.colors;
        let colors = |at: usize| {
            // The number of one of the drawing's colours, or the colour itself.
            let own = palette.get(b.u8(at) as usize).copied();
            let c = own.unwrap_or(if new { b.get::<3>(at + 1) } else { [0; 3] });
            format!("#{}", super::word::hex(c))
        };
        if self.shapes.is_empty() {
            return;
        }
        // Numbers after the byte that tells their unit.
        let values = |names: &[&str], at: usize| -> Vec<(String, String)> { names.iter().enumerate().filter(|(i, _)| at + i * 9 + 9 <= r.data.len()).map(|(i, n)| (n.to_string(), num(b.f64(at + i * 9 + 1)))).collect() };
        if r.kind == 0x92 {
            self.unit = b.u8(45);
        }
        let mut cells: Vec<(String, String)> = Vec::new();
        let mut put = |n: &str, v: String| cells.push((n.to_string(), v));
        let mut more = Vec::new();
        // A row of a section, for those that are rows.
        let mut row: Option<(&str, &str)> = None;
        match r.kind {
            0x9B => {
                more = values(&["PinX", "PinY", "Width", "Height", "LocPinX", "LocPinY", "Angle"], 0);
                put("FlipX", b.u8(63).to_string());
                put("FlipY", b.u8(64).to_string());
            }
            0x9C => more = values(&["TxtPinX", "TxtPinY", "TxtWidth", "TxtHeight", "TxtLocPinX", "TxtLocPinY", "TxtAngle"], 0),
            0x9D => more = values(&["BeginX", "BeginY", "EndX", "EndY"], 0),
            0x92 => more = values(&["PageWidth", "PageHeight", "ShdwOffsetX", "ShdwOffsetY", "PageScale", "DrawingScale"], 0),
            0x85 if r.data.len() >= 24 => {
                more = values(&["LineWeight"], 0);
                put("LineColor", colors(9));
                let k = if new { 14 } else { 10 };
                if new {
                    put("LineColorTrans", num(b.u8(13) as f64 / 255.0));
                }
                put("LinePattern", b.u8(k).to_string());
                put("Rounding", num(b.f64(k + 2)));
                for (i, n) in ["EndArrowSize", "BeginArrow", "EndArrow", "LineCap", "BeginArrowSize"].into_iter().enumerate() {
                    if n != "BeginArrowSize" || new {
                        put(n, b.u8(k + 10 + i).to_string());
                    }
                }
            }
            0x86 if r.data.len() >= 8 => {
                let w = if new { 5 } else { 1 };
                let mut at = 0;
                for n in ["FillForegnd", "FillBkgnd", "FillPattern", "ShdwForegnd", "ShdwBkgnd", "ShdwPattern"] {
                    if n.ends_with("Pattern") {
                        put(n, b.u8(at).to_string());
                        at += 1;
                        continue;
                    }
                    put(n, colors(at));
                    if new {
                        put(&format!("{n}Trans"), num(b.u8(at + 4) as f64 / 255.0));
                    }
                    at += w;
                }
                if version > 6 && r.data.len() >= 41 {
                    put("ShapeShdwOffsetX", num(b.f64(24)));
                    put("ShapeShdwOffsetY", num(b.f64(33)));
                }
            }
            0x87 => {
                more = values(&["LeftMargin", "RightMargin", "TopMargin", "BottomMargin"], 0);
                put("VerticalAlign", b.u8(36).to_string());
                // Zero for none, then the colours from one on.
                let n = b.u8(37);
                put("TextBkgnd", match palette.get((n as usize).wrapping_sub(1)) {
                    _ if n == 255 => "0".into(),
                    Some(c) => format!("#{}", super::word::hex(*c)),
                    None if n > 0 && new => colors(37),
                    None => "0".into(),
                });
                if new {
                    put("TextBkgndTrans", num(b.u8(41) as f64 / 255.0));
                    put("TextDirection", b.u16(64).to_string());
                }
            }
            0x94 if r.data.len() >= 20 => {
                row = Some(("Character", ""));
                let (font, color, style, size) = if new { (b.u16(4), 6, 11, 18) } else { (b.u16(2), 4, 5, 12) };
                put("Font", font.to_string());
                put("Color", colors(color));
                put("Style", b.u8(style).to_string());
                put("Case", b.u8(style + 1).to_string());
                put("Pos", b.u8(style + 2).to_string());
                put("Size", num(b.f64(size)));
                if version > 6 && r.data.len() >= 60 {
                    put("Letterspace", num(b.f64(52)));
                }
            }
            0x95 => {
                row = Some(("Paragraph", ""));
                let at = if new { 4 } else { 2 };
                more = values(&["IndFirst", "IndLeft", "IndRight", "SpLine", "SpBefore", "SpAfter"], at);
                put("HorzAlign", b.u8(at + 54).to_string());
                if new {
                    put("Bullet", b.u8(at + 55).to_string());
                }
            }
            0x89 => {
                for (i, n) in ["NoFill", "NoLine", "NoShow"].into_iter().enumerate() {
                    put(n, (b.u8(0) >> i & 1).to_string());
                }
            }
            0x8A | 0x8B => {
                row = Some(("Geometry", if r.kind == 0x8A { "MoveTo" } else { "LineTo" }));
                more = values(&["X", "Y"], 0);
            }
            0x8C => {
                row = Some(("Geometry", "ArcTo"));
                more = values(&["X", "Y", "A"], 0);
            }
            0x8D => {
                row = Some(("Geometry", "InfiniteLine"));
                more = values(&["X", "Y", "A", "B"], 0);
            }
            0x8F => {
                row = Some(("Geometry", "Ellipse"));
                more = values(&["X", "Y", "A", "B", "C", "D"], 0);
            }
            0x90 => {
                row = Some(("Geometry", "EllipticalArcTo"));
                more = values(&["X", "Y", "A", "B", "C", "D"], 0);
            }
            0xA5 => {
                row = Some(("Geometry", "SplineStart"));
                more = values(&["X", "Y"], 0);
                for (i, n) in ["A", "B", "C"].into_iter().enumerate() {
                    put(n, num(b.f64(18 + 8 * i)));
                }
                put("D", b.u8(42).to_string());
            }
            0xA6 => {
                row = Some(("Geometry", "SplineKnot"));
                more = values(&["X", "Y"], 0);
                put("A", num(b.f64(18)));
            }
            0xC1 | 0xC3 => {
                row = Some(("Geometry", if r.kind == 0xC1 { "PolylineTo" } else { "NURBSTo" }));
                more = values(&["X", "Y"], 0);
                if r.kind == 0xC3 {
                    for (i, n) in ["A", "B", "C", "D"].into_iter().enumerate() {
                        put(n, num(b.f64(18 + 8 * i)));
                    }
                }
                // The points come later, under this number.
                put("E", format!("@{}", b.u32(if r.kind == 0xC1 { 18 } else { 50 })));
            }
            0xA4 => {
                put("NonPrinting", (b.u8(0) >> 1 & 1).to_string());
                put("HideText", (b.u8(0) >> 5 & 1).to_string());
            }
            0x98 => {
                more = values(&["ImgOffsetX", "ImgOffsetY", "ImgWidth", "ImgHeight"], 0);
            }
            _ => {}
        }
        cells.append(&mut more);
        let words = matches!(r.kind, 0x2D).then(|| self.decode(r.data, 1252));
        let Some(s) = self.shapes.last_mut() else { return };
        match (r.kind, row) {
            (0x6C, _) => {
                s.geometry += 1;
                s.rows.push(("Geometry", s.geometry - 1, r.order.clone()));
            }
            (0x69, _) => s.rows.push(("Character", 0, r.order.clone())),
            (0x6A, _) => s.rows.push(("Paragraph", 0, r.order.clone())),
            (0x66 | 0x70, _) if !r.order.is_empty() => s.rows.push(("Field", r.kind, r.order.clone())),
            (0x65, _) => s.members = r.order.clone(),
            (0x89, _) => {
                let n = s.geometry.max(1) - 1;
                s.shape.sections.entry(("Geometry".into(), n)).or_default().cells.extend(cells);
            }
            (_, Some((section, kind))) => {
                let n = if section == "Geometry" { s.geometry.max(1) - 1 } else { 0 };
                let t = s.shape.sections.entry((section.to_string(), n)).or_default();
                let ix = r.id;
                t.rows.insert(ix, Line { kind: kind.to_string(), cells: cells.into_iter().collect(), gone: false });
                let count = if new { b.u32(0) } else { b.u16(0) as u32 } as usize;
                match r.kind {
                    0x94 => s.chars.push((ix, (count, if new { b.u16(4) } else { b.u16(2) } as u32))),
                    0x95 => s.paras.push((ix, (count, 0))),
                    _ => {}
                }
            }
            (0x0E, _) => s.text = Some(Bytes(r.data).from(8).to_vec()),
            (0x2D, _) => drop(s.names.insert(r.id, words.unwrap_or_default().trim_end_matches('\0').to_string())),
            (0xA1, _) => s.fields.push((r.id, r.data.to_vec())),
            (0x83, _) => {
                s.order.push((r.id, if new { b.u32(0) } else { b.u16(0) as u32 }));
            }
            (0xA7, _) => s.layers = Some(r.data.to_vec()),
            (0xA8, _) => {
                let at = if new { 14 } else { 6 };
                let t: &mut Section = s.shape.sections.entry(("Layer".into(), 0)).or_default();
                let on = |v: u8| ((v != 0) as u8).to_string();
                t.rows.insert(r.id, Line { cells: HashMap::from([("Visible".to_string(), on(b.u8(at))), ("Print".to_string(), on(b.u8(at + 1)))]), ..Line::default() });
            }
            (0x98, _) => {
                s.shape.cells.extend(cells);
                s.foreign = Some((b.u16(38), b.f64(44), b.f64(52)));
            }
            (0x0C, _) => s.shape.picture = Some(r.data.to_vec()),
            (0x1F, _) => s.object.extend_from_slice(r.data),
            _ => s.shape.cells.extend(cells),
        }
    }

    /// The shapes as a tree: the sheet of the page, and what is on it.
    fn finish(mut self) -> (Shape, Vec<Shape>) {
        let mut sheet = Raw::default();
        let mut by: HashMap<u32, Raw> = HashMap::new();
        let mut ids = Vec::new();
        for mut s in std::mem::take(&mut self.shapes) {
            self.complete(&mut s);
            if s.kind == 0x46 {
                sheet = s;
            } else {
                ids.push(s.shape.id);
                by.insert(s.shape.id, s);
            }
        }
        // Members that their group does not name come after those it does.
        for id in &ids {
            let Some(parent) = by.get(id).map(|s| s.parent) else { continue };
            let group = if parent == 0 || !by.contains_key(&parent) { Some(&mut sheet) } else { by.get_mut(&parent) };
            if let Some(g) = group.filter(|g| !g.order.iter().any(|o| o.1 == *id)) {
                g.order.push((NONE, *id));
            }
        }
        fn take(order: &[(u32, u32)], by: &mut HashMap<u32, Raw>, depth: u8) -> Vec<Shape> {
            let mut v = Vec::new();
            for (_, id) in order {
                let Some(mut s) = by.remove(id) else { continue };
                if depth < 40 {
                    s.shape.inner = take(&s.order, by, depth + 1);
                }
                v.push(s.shape);
            }
            v
        }
        let shapes = take(&sheet.order, &mut by, 0);
        (sheet.shape, shapes)
    }

    /// Puts together what several records say about a shape.
    fn complete(&self, s: &mut Raw) {
        s.order = sorted(std::mem::take(&mut s.order), &s.members);
        for (name, n, order) in std::mem::take(&mut s.rows) {
            match name {
                "Character" => s.chars = sorted(std::mem::take(&mut s.chars), &order),
                "Paragraph" => s.paras = sorted(std::mem::take(&mut s.paras), &order),
                "Field" => {
                    if !s.fields.is_empty() {
                        s.fields = sorted(std::mem::take(&mut s.fields), &order);
                    }
                }
                _ => {
                    if let Some(t) = s.shape.sections.get_mut(&(name.to_string(), n)) {
                        let rows = sorted(std::mem::take(&mut t.rows).into_iter().collect(), &order);
                        t.rows = rows.into_iter().enumerate().map(|(i, r)| (i as u32, r.1)).collect();
                    }
                }
            }
        }
        if let Some(d) = s.layers.take() {
            let new = self.version >= 6;
            let id = if new { Bytes(&d).u32(0) } else { Bytes(&d).u16(0) as i16 as u32 };
            let v = s.names.get(&id).cloned().or_else(|| self.formula(&d, if new { 6 } else { 4 }, 0));
            if let Some(v) = v {
                s.shape.cells.insert("LayerMember".into(), v);
            }
        }
        // Points of curves, which the geometry refers to.
        for t in s.shape.sections.iter_mut().filter(|t| t.0 .0 == "Geometry") {
            for l in t.1.rows.values_mut() {
                let Some(id) = l.cells.get("E").and_then(|e| e.strip_prefix('@')).and_then(|e| e.parse().ok()) else { continue };
                let found = self.points.get(&id).map(|d| curve(Bytes(d)));
                l.cells.insert("E".into(), found.unwrap_or_default());
            }
        }
        if s.shape.picture.is_none() && is_cfb(&s.object) {
            s.shape.picture = presentation(&s.object);
        } else if let Some(d) = &mut s.shape.picture {
            bitmap(d);
            if let (true, Some((_, w, h))) = (d.starts_with(&[1, 0, 9, 0]), s.foreign) {
                *d = placeable(d, w * 2540.0, h * 2540.0);
            }
        }
        if s.kind == 0x4D && s.shape.picture.is_none() && s.object.is_empty() {
            // Guides are for drawing only.
            s.shape.gone = true;
        }
        s.shape.fields = s.fields.iter().map(|f| self.field(&f.1, &s.names)).collect();
        let Some(t) = s.text.take() else { return };
        let wide = if self.version > 6 { 2 } else { 1 };
        let mut n = t.len() / wide;
        while n > 0 && t[(n - 1) * wide..n * wide].iter().all(|b| *b == 0) {
            n -= 1;
        }
        let mut pieces = Vec::new();
        let mut fields = 0;
        // Where the formats change, in characters.
        let ends = |counts: &mut dyn Iterator<Item = usize>| {
            let mut at = 0usize;
            let mut v: Vec<usize> = counts.map(|c| { at = if c == 0 { n } else { at.saturating_add(c) }; at }).collect();
            if let Some(l) = v.last_mut() {
                *l = usize::MAX;
            }
            v
        };
        let chars = ends(&mut s.chars.iter().map(|c| c.1 .0));
        let paras = ends(&mut s.paras.iter().map(|c| c.1 .0));
        let (mut at, mut c, mut p) = (0, 0, 0);
        while at < n {
            while chars.get(c).is_some_and(|e| *e <= at) {
                c += 1;
            }
            while paras.get(p).is_some_and(|e| *e <= at) {
                p += 1;
            }
            let end = chars.get(c).copied().unwrap_or(n).min(paras.get(p).copied().unwrap_or(n)).min(n).max(at + 1);
            let font = s.chars.get(c).map_or(0, |c| c.1 .1);
            let page = self.pages.get(&font).copied().unwrap_or(1252);
            pieces.extend([Piece::Char(s.chars.get(c).map_or(0, |c| c.0)), Piece::Para(s.paras.get(p).map_or(0, |c| c.0))]);
            let t = self.decode(&t[at * wide..end * wide], page);
            let mut out = String::new();
            let mut t = t.chars();
            while let Some(ch) = t.next() {
                match ch {
                    // A place for a field; the oldest say more after it.
                    '\u{FFFC}' | '\u{1E}' => {
                        pieces.extend([Piece::Text(std::mem::take(&mut out)), Piece::Field(fields)]);
                        fields += 1;
                        if self.version < 6 {
                            t.by_ref().take(3).for_each(drop);
                        }
                    }
                    '\u{2028}' | '\u{B}' | '\r' => out.push('\n'),
                    '\0' => {}
                    ch => out.push(ch),
                }
            }
            pieces.push(Piece::Text(out));
            at = end;
        }
        s.shape.text = Some(pieces);
    }

    /// What the formula of a cell says, when it is one plain value: a text
    /// or a number. The formulas follow the record's own data.
    fn formula(&self, d: &[u8], from: usize, cell: u8) -> Option<String> {
        let b = Bytes(d);
        let head = if self.version >= 6 { 4 } else { 2 };
        let size = |at: usize| if head == 4 { b.u32(at) as usize } else { b.u16(at) as usize };
        // Where they begin is not always the same.
        for mut at in from..(from + 24).min(d.len()) {
            while at + head + 3 < d.len() {
                let n = size(at);
                if n < head + 3 || at.saturating_add(n) > d.len() || d[at + n - 1] != 0xFE || !matches!(d[at + head], 2 | 3) {
                    break;
                }
                if d[at + head] == 2 && d[at + head + 1] == cell {
                    let v = at + head + 2;
                    return match d[v] {
                        0x60 => Some(self.decode(d.get(v + 2..v + 2 + d[v + 1] as usize * if self.version > 6 { 2 } else { 1 })?, 1252)),
                        0x61 => Some(b.u8(v + 1).to_string()),
                        0x62 => Some(b.u16(v + 1).to_string()),
                        _ => None,
                    };
                }
                at += n;
            }
        }
        None
    }

    /// What a field in a text shows.
    fn field(&self, d: &[u8], names: &HashMap<u32, String>) -> String {
        let b = Bytes(d);
        let new = self.version >= 6;
        let id = |at: usize| if new { b.u32(at) } else { b.u16(at) as i16 as u32 };
        let at = if new { 7 } else { 3 };
        let (unit, value) = (b.u8(at), b.f64(at + 1));
        // How to write it: a text, or the number of one.
        let form = if new { names.get(&b.u32(18)).filter(|_| b.u8(17) == 0xE8).cloned() } else { None };
        let form = form.or_else(|| self.formula(d, if new { 34 } else { 12 }, 2)).unwrap_or_else(|| if new { b.u16(30).to_string() } else { String::new() });
        if matches!(unit, 0xE7 | 0xE8) {
            let t = names.get(&id(at + 1)).cloned().unwrap_or_default();
            return match form.as_str() {
                "@-" | "38" | "esc(38)" => t.to_lowercase(),
                "@+" | "39" | "esc(39)" => t.to_uppercase(),
                _ => t,
            };
        }
        let unit = if unit == 64 || unit == 63 { self.unit } else { unit };
        super::visio::shown(value, unit, &form)
    }
}

/// Points of a curve as the formula that the XML formats have.
fn curve(b: Bytes) -> String {
    let mut s = String::new();
    match b.u8(0) {
        0x80 => {
            let n = (b.u32(27) as usize).min(b.0.len() / 32);
            s = format!("NURBS({},{},{},{}", b.f64(15), b.u16(23), b.u8(25), b.u8(26));
            for i in 0..n {
                let at = 31 + 32 * i;
                s.push_str(&format!(",{},{},{},{}", b.f64(at), b.f64(at + 8), b.f64(at + 16), b.f64(at + 24)));
            }
            s.push(')');
        }
        0x82 => {
            let n = (b.u32(17) as usize).min(b.0.len() / 16);
            s = format!("POLYLINE({},{}", b.u8(15), b.u8(16));
            for i in 0..n {
                s.push_str(&format!(",{},{}", b.f64(21 + 16 * i), b.f64(29 + 16 * i)));
            }
            s.push(')');
        }
        _ => {}
    }
    s
}

/// The picture that an embedded object keeps of itself.
pub fn presentation(d: &[u8]) -> Option<Vec<u8>> {
    let c = Cfb::open(d)?;
    let s = c.stream("\u{2}OlePres000")?;
    let b = Bytes(&s);
    let (w, h, n) = (b.u32(28) as f64, b.u32(32) as f64, b.u32(36) as usize);
    let mut p = s.get(40..40usize.saturating_add(n).min(s.len()))?.to_vec();
    if p.len() < 18 {
        return None;
    }
    bitmap(&mut p);
    Some(if p.starts_with(&[1, 0, 9, 0]) { placeable(&p, w, h) } else { p })
}

/// A Windows metafile with its size (in hundredths of a millimetre) before it.
fn placeable(d: &[u8], w: f64, h: f64) -> Vec<u8> {
    let (w, h) = (w.abs().max(1.0), h.abs().max(1.0));
    let k = (30_000.0 / w.max(h)).min(1.0);
    let mut v = Vec::with_capacity(d.len() + 22);
    v.extend(0x9AC6_CDD7u32.to_le_bytes());
    for n in [0, 0, 0, (w * k) as u16, (h * k) as u16, ((2540.0 * k) as u16).max(1), 0, 0] {
        v.extend(n.to_le_bytes());
    }
    let sum = v.chunks_exact(2).fold(0, |s, c| s ^ u16::from_le_bytes([c[0], c[1]]));
    v.extend(sum.to_le_bytes());
    v.extend_from_slice(d);
    v
}

pub fn open(c: &Cfb) -> Result<Package> {
    let d = c.stream("VisioDocument").ok_or_else(|| Error::Syntax("no drawing in the file".into()))?;
    if !d.starts_with(b"Visio (TM) Drawing") {
        return Err(Error::Syntax("not a Visio drawing".into()));
    }
    let version = Bytes(&d).u8(0x1A);
    let f = File { d: &d, version };
    let root = f.pointer(&d, 0x24);
    let top = f.part(&root);
    let parts = f.pointers(&root, &top);
    let mut left = MOST;

    let mut colors: Vec<[u8; 3]> = Vec::new();
    let mut fonts: HashMap<u32, String> = HashMap::new();
    let mut pages: HashMap<u32, u16> = HashMap::new();
    for (_, p) in &parts {
        match p.kind {
            0x16 => {
                let part = f.part(p);
                let b = Bytes(&part.data);
                let n = b.u8(part.skip + 2) as usize;
                colors = (0..n).map(|i| b.get::<4>(part.skip + 4 + 4 * i)).map(|c| [c[0], c[1], c[2]]).collect();
            }
            // Names of fonts: each in its own part, or all in records.
            0xD8 => {
                for (id, q) in f.pointers(p, &f.part(p)) {
                    if q.kind == 0xD7 {
                        let part = f.part(&q);
                        let u: Vec<u16> = Bytes(&part.data).from(part.skip + 4).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
                        fonts.insert(id, String::from_utf16_lossy(&u));
                    }
                }
            }
            0x18 => f.records(&f.part(p).data, &mut |r| {
                if r.kind == 0x19 {
                    let at = if version >= 6 { 6 } else { 4 };
                    let page = codepage::of_charset(Bytes(r.data).u8(2));
                    let t: Vec<u8> = Bytes(r.data).from(at).iter().copied().take_while(|c| *c != 0).collect();
                    fonts.insert(r.id, codepage::decode(page, &t));
                    pages.insert(r.id, page);
                }
            }),
            _ => {}
        }
    }
    let read = |p: &Pointer, left: &mut usize| -> (Shape, Vec<Shape>, Vec<u8>) {
        let mut r = Reader { version, pages: &pages, colors: &colors, shapes: Vec::new(), unit: 65, points: HashMap::new() };
        let part = f.part(p);
        let mut head = Vec::new();
        let mut one = |data: &[u8], id: Option<u32>, r: &mut Reader, head: &mut Vec<u8>| {
            f.records(data, &mut |x| {
                if *left == 0 {
                    return;
                }
                *left -= (x.level <= 1) as usize;
                if matches!(x.kind, 0x15 | 0x1E) && head.is_empty() {
                    *head = x.data.to_vec();
                } else {
                    r.record(&x, id);
                }
            });
        };
        if matches!(p.format >> 4, 0xC | 0xD) {
            one(&part.data, None, &mut r, &mut head);
        }
        for (id, q) in f.pointers(p, &part) {
            if matches!(q.kind, 0x46..=0x4E) && matches!(q.format >> 4, 0xC | 0xD) {
                one(&f.part(&q).data, Some(id), &mut r, &mut head);
            }
        }
        let (sheet, shapes) = r.finish();
        (sheet, shapes, head)
    };

    let mut styles = HashMap::new();
    for (_, p) in parts.iter().filter(|p| p.1.kind == 0x1A) {
        let mut r = Reader { version, pages: &pages, colors: &colors, shapes: Vec::new(), unit: 65, points: HashMap::new() };
        f.records(&f.part(p).data, &mut |x| {
            // Styles are shapes of their own kind.
            if x.kind == 0x4A && x.level == 1 {
                let b = Bytes(x.data);
                let some = |v: u32| Some(v).filter(|v| *v != NONE && (version >= 6 || *v != 0xFFFF));
                let at = |i: usize| some(if version >= 6 { b.u32(34 + 8 * i) } else { b.u16(10 + 2 * i) as u32 });
                let shape = Shape { id: x.id, styles: [at(0), at(1), at(2)], ..Shape::default() };
                r.shapes.push(Raw { kind: 0x4A, shape, ..Raw::default() });
            } else {
                r.record(&x, None);
            }
        });
        for s in std::mem::take(&mut r.shapes) {
            styles.insert(s.shape.id, s.shape);
        }
    }
    let mut masters = HashMap::new();
    let (mut list, mut grounds) = (Vec::new(), Vec::new());
    for (_, p) in &parts {
        if !matches!(p.kind, 0x1D | 0x27) {
            continue;
        }
        let part = f.part(p);
        let order = f.order(&part);
        for (id, q) in sorted(f.pointers(p, &part), &order) {
            match q.kind {
                0x1E => {
                    let (_, inner, _) = read(&q, &mut left);
                    masters.insert(id, Shape { inner, ..Shape::default() });
                }
                0x15 => {
                    let (sheet, shapes, head) = read(&q, &mut left);
                    let b = Bytes(&head);
                    let back = if version >= 6 { Some(b.u32(8)).filter(|v| *v != NONE) } else { Some(b.u16(0) as u32).filter(|v| *v != 0xFFFF) };
                    // Backgrounds are not in the order.
                    if !order.is_empty() && !order.contains(&id) {
                        grounds.push(id);
                    }
                    list.push((id, back, sheet, shapes));
                }
                _ => {}
            }
        }
    }
    grounds.extend(list.iter().filter_map(|p| p.1));
    let pages = list.into_iter().map(|(id, back, sheet, shapes)| page_of(id, back, grounds.contains(&id), sheet, shapes)).collect();
    Drawing::new(styles, masters, colors, fonts, pages).write(c.summary())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::office::visio::shown;

    #[test]
    fn unpacks_runs() {
        // "abc" as it is, then six bytes from three back (window place 4096 - 18).
        let d = [0b0111, b'a', b'b', b'c', 0xEE, 0xF3];
        assert_eq!(unpack(&d), b"abcabcabc");
    }

    #[test]
    fn records_with_what_follows_them() {
        let head = |kind: u32, id: u32, list: u32, len: u32, level: u16, mark: u8| {
            let mut v: Vec<u8> = [kind, id, list, len].iter().flat_map(|n| n.to_le_bytes()).collect();
            v.extend(level.to_le_bytes());
            v.push(mark);
            v
        };
        let mut d = head(0x65, 4, 2, 32, 2, 0x54);
        for n in [0x18u32, 8, 0, 0, 0, 2, 2, 0, 7, 3, 0] {
            d.extend(n.to_le_bytes());
        }
        d.extend(head(0x83, 1, 0, 4, 3, 0x55));
        d.extend([9, 0, 0, 0]);
        let mut got = Vec::new();
        File { d: &[], version: 11 }.records(&d, &mut |r| got.push((r.kind, r.id, r.data.len(), r.order)));
        assert_eq!(got, [(0x65, 4, 32, vec![7, 3]), (0x83, 1, 4, vec![])]);
        assert_eq!(sorted(vec![(3, 'a'), (1, 'b'), (7, 'c')], &[7, 3]), [(7, 'c'), (3, 'a'), (1, 'b')]);
    }

    #[test]
    fn fields_show_their_values() {
        assert_eq!(shown(246.0, 67, "esc(10)"), "20' 6\"");
        assert_eq!(shown(300.0, 67, "18"), "25 ft");
        assert_eq!(shown(-0.087_266_462_6, 80, "12"), "-5 deg");
        assert_eq!(shown(0.393_700_787, 69, "esc(5)"), "1.0 cm");
        assert_eq!(shown(1.0, 32, "<,%>0.00u"), "100.00%");
        assert_eq!(shown(1.0, 32, "<,$>UUU #,##0.00"), "USD 1.00");
        assert_eq!(shown(37_909.333_333, 32, "{{dd/MM/yyyy}}"), "15/10/2003");
        assert_eq!(shown(43_652.13, 40, "{<200>}"), "7/6/2019");
    }
}
