//! Drawings as Office kept them before DrawingML (MS-ODRAW, "Escher"): a
//! tree of records with shapes, their properties and pictures.

use super::word::{emu, hex, Word};
use std::collections::HashMap;
use std::fmt::Write;

#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub instance: u16,
    pub kind: u16,
    pub body: &'a [u8],
}

pub fn u16_at(d: &[u8], p: usize) -> u16 {
    d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_at(d: &[u8], p: usize) -> u32 {
    d.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn i32_at(d: &[u8], p: usize) -> i32 {
    u32_at(d, p) as i32
}

pub fn i16_at(d: &[u8], p: usize) -> i16 {
    u16_at(d, p) as i16
}

/// The records in a piece of data.
pub fn records(d: &[u8]) -> impl Iterator<Item = Record<'_>> {
    let mut p = 0;
    std::iter::from_fn(move || {
        let h = d.get(p..p + 8)?;
        let v = u16_at(h, 0);
        let len = u32_at(h, 4) as usize;
        let body = &d[p + 8..(p + 8).saturating_add(len).min(d.len())];
        p = (p + 8).saturating_add(len);
        Some(Record { instance: v >> 4, kind: u16_at(h, 2), body })
    })
}

impl<'a> Record<'a> {
    pub fn child(&self, kind: u16) -> Option<Record<'a>> {
        records(self.body).find(|r| r.kind == kind)
    }
}

/// Properties by number; those with data have it beside their value.
#[derive(Default, Clone)]
pub struct Props<'a>(HashMap<u16, (u32, &'a [u8])>);

impl<'a> Props<'a> {
    pub fn add(&mut self, r: &Record<'a>) {
        let n = r.instance as usize;
        let mut at = 6 * n;
        for i in 0..n {
            let (id, v) = (u16_at(r.body, 6 * i), u32_at(r.body, 6 * i + 2));
            let data = if id & 0x8000 != 0 {
                let d = r.body.get(at..(at + v as usize).min(r.body.len())).unwrap_or(&[]);
                at += v as usize;
                d
            } else {
                &[]
            };
            self.0.insert(id & 0x3FFF, (v, data));
        }
    }

    pub fn get(&self, id: u16) -> Option<u32> {
        self.0.get(&id).map(|v| v.0)
    }

    pub fn int(&self, id: u16) -> Option<i32> {
        self.get(id).map(|v| v as i32)
    }

    pub fn data(&self, id: u16) -> Option<&'a [u8]> {
        self.0.get(&id).map(|v| v.1).filter(|d| !d.is_empty())
    }

    /// A flag: bit `bit` of a group of them, when its "use" bit is set.
    pub fn flag(&self, group: u16, bit: u32) -> Option<bool> {
        let v = self.get(group)?;
        (v >> (bit + 16) & 1 == 1).then_some(v >> bit & 1 == 1)
    }

    pub fn text(&self, id: u16) -> Option<String> {
        let u: Vec<u16> = self.data(id)?.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
        Some(String::from_utf16_lossy(&u))
    }

    /// Takes over what is not set here.
    pub fn inherit(&mut self, from: &Props<'a>) {
        for (k, v) in &from.0 {
            self.0.entry(*k).or_insert(*v);
        }
    }
}

/// The picture in a blip record, as a file.
pub fn blip(r: &Record) -> Option<Vec<u8>> {
    // One or two checksums come first.
    let two = match r.kind {
        0xF01A => r.instance == 0x3D5,
        0xF01B => r.instance == 0x217,
        0xF01C => r.instance == 0x543,
        0xF01D | 0xF02A => matches!(r.instance, 0x46B | 0x6E3),
        0xF01E => r.instance == 0x6E1,
        0xF01F => r.instance == 0x7A9,
        0xF029 => r.instance == 0x6E5,
        _ => return None,
    };
    let at = if two { 32 } else { 16 };
    if r.kind <= 0xF01C {
        let h = r.body.get(at..at + 34)?;
        let d = r.body.get(at + 34..)?;
        let mut data = if h[32] == 0 { crate::filter::flate_decode(d, (u32_at(h, 0) as usize).min(1 << 28)).0 } else { d.to_vec() };
        if r.kind == 0xF01B && !data.starts_with(&[0xD7, 0xCD, 0xC6, 0x9A]) {
            // The size, which a file has before the records.
            let (w, h) = (i32_at(h, 20) as f32 / 12700.0, i32_at(h, 24) as f32 / 12700.0);
            data = placeable(data, w, h);
        }
        if r.kind == 0xF01C {
            let mut f = vec![0; 512];
            f.append(&mut data);
            data = f;
        }
        return (!data.is_empty()).then_some(data);
    }
    let d = r.body.get(at + 1..)?;
    if r.kind == 0xF01F {
        return dib(d);
    }
    (!d.is_empty()).then(|| d.to_vec())
}

/// A bitmap without its file header, with one.
pub fn dib(d: &[u8]) -> Option<Vec<u8>> {
    let head = u32_at(d, 0);
    let colors = if head == 12 {
        let n = u16_at(d, 10);
        if n <= 8 { 3 << n } else { 0 }
    } else {
        let (n, used) = (u16_at(d, 14), u32_at(d, 32));
        let masks = if u32_at(d, 16) == 3 && head == 40 { 12 } else { 0 };
        masks + 4 * if used > 0 { used.min(256) } else if n <= 8 { 1 << n } else { 0 }
    };
    if !(12..=256).contains(&head) {
        return None;
    }
    let mut f = b"BM".to_vec();
    f.extend_from_slice(&(14 + d.len() as u32).to_le_bytes());
    f.extend_from_slice(&[0; 4]);
    f.extend_from_slice(&(14 + head + colors).to_le_bytes());
    f.extend_from_slice(d);
    Some(f)
}

/// The records of a Windows metafile with the header that gives its size.
pub fn placeable(d: Vec<u8>, w: f32, h: f32) -> Vec<u8> {
    if w <= 0.0 || h <= 0.0 || !matches!(d.get(..2), Some([1 | 2, 0])) {
        return d;
    }
    // The extent of the window, in which the records draw.
    let (mut org, mut ext) = ((0i16, 0i16), None);
    let mut p = 18;
    while let Some(b) = d.get(p..p + 10) {
        let n = u32_at(b, 0) as usize * 2;
        match u16_at(b, 4) {
            0x020B => org = (i16_at(b, 8), i16_at(b, 6)),
            0x020C if ext.is_none() => ext = Some((i16_at(b, 8), i16_at(b, 6))),
            _ => {}
        }
        if n < 6 {
            break;
        }
        p += n;
    }
    let Some((ew, eh)) = ext.filter(|e| e.0 > 0 && e.1 > 0) else { return d };
    let inch = (ew as f32 * 72.0 / w).round().clamp(1.0, 65535.0) as u16;
    let mut f = vec![0xD7, 0xCD, 0xC6, 0x9A, 0, 0];
    let _ = h;
    for v in [org.0, org.1, org.0.wrapping_add(ew), org.1.wrapping_add(eh)] {
        f.extend_from_slice(&v.to_le_bytes());
    }
    f.extend_from_slice(&inch.to_le_bytes());
    f.extend_from_slice(&[0; 4]);
    let sum = f.chunks_exact(2).fold(0u16, |s, b| s ^ u16::from_le_bytes([b[0], b[1]]));
    f.extend_from_slice(&sum.to_le_bytes());
    f.extend_from_slice(&d);
    f
}

/// The pictures of a document, by their numbers from 1. Those kept apart
/// are in `delay`.
pub fn blips(store: &Record, delay: &[u8]) -> Vec<Option<Vec<u8>>> {
    records(store.body)
        .map(|r| {
            if r.kind != 0xF007 {
                return blip(&r);
            }
            let name = *r.body.get(33)? as usize;
            if let Some(b) = r.body.get(36 + name..).and_then(|d| records(d).next()).and_then(|b| blip(&b)) {
                return Some(b);
            }
            let at = u32_at(r.body, 28) as usize;
            records(delay.get(at..)?).next().and_then(|b| blip(&b))
        })
        .collect()
}

/// DrawingML's names of the shape types.
pub fn preset(kind: u16) -> Option<&'static str> {
    Some(match kind {
        1 | 75 | 201 | 202 => "rect",
        2 => "roundRect",
        3 => "ellipse",
        4 => "diamond",
        5 => "triangle",
        6 => "rtTriangle",
        7 => "parallelogram",
        8 => "trapezoid",
        9 => "hexagon",
        10 => "octagon",
        11 => "plus",
        12 => "star5",
        13 => "rightArrow",
        15 => "homePlate",
        16 => "cube",
        17 => "wedgeRoundRectCallout",
        18 => "star16",
        19 => "arc",
        20 | 32 => "line",
        21 => "plaque",
        22 => "can",
        23 => "donut",
        33 => "bentConnector2",
        34 => "bentConnector3",
        35 => "bentConnector4",
        36 => "bentConnector5",
        37 => "curvedConnector2",
        38 => "curvedConnector3",
        39 => "curvedConnector4",
        40 => "curvedConnector5",
        41 => "callout1",
        42 => "callout2",
        43 => "callout3",
        44 => "accentCallout1",
        45 => "accentCallout2",
        46 => "accentCallout3",
        47 => "borderCallout1",
        48 => "borderCallout2",
        49 => "borderCallout3",
        50 => "accentBorderCallout1",
        51 => "accentBorderCallout2",
        52 => "accentBorderCallout3",
        53 => "ribbon",
        54 => "ribbon2",
        55 => "chevron",
        56 => "pentagon",
        57 => "noSmoking",
        58 => "star8",
        59 => "star16",
        60 => "star32",
        61 => "wedgeRectCallout",
        62 => "wedgeRoundRectCallout",
        63 => "wedgeEllipseCallout",
        64 => "wave",
        65 => "foldedCorner",
        66 => "leftArrow",
        67 => "downArrow",
        68 => "upArrow",
        69 => "leftRightArrow",
        70 => "upDownArrow",
        71 => "irregularSeal1",
        72 => "irregularSeal2",
        73 => "lightningBolt",
        74 => "heart",
        76 => "quadArrow",
        77 => "leftArrowCallout",
        78 => "rightArrowCallout",
        79 => "upArrowCallout",
        80 => "downArrowCallout",
        81 => "leftRightArrowCallout",
        82 => "upDownArrowCallout",
        83 => "quadArrowCallout",
        84 => "bevel",
        85 => "leftBracket",
        86 => "rightBracket",
        87 => "leftBrace",
        88 => "rightBrace",
        89 => "leftUpArrow",
        90 => "bentUpArrow",
        91 => "bentArrow",
        92 => "star24",
        93 => "stripedRightArrow",
        94 => "notchedRightArrow",
        95 => "blockArc",
        96 => "smileyFace",
        97 => "verticalScroll",
        98 => "horizontalScroll",
        99 => "circularArrow",
        101 => "uturnArrow",
        102 => "curvedRightArrow",
        103 => "curvedLeftArrow",
        104 => "curvedUpArrow",
        105 => "curvedDownArrow",
        106 => "cloudCallout",
        107 => "ellipseRibbon",
        108 => "ellipseRibbon2",
        109 => "flowChartProcess",
        110 => "flowChartDecision",
        111 => "flowChartInputOutput",
        112 => "flowChartPredefinedProcess",
        113 => "flowChartInternalStorage",
        114 => "flowChartDocument",
        115 => "flowChartMultidocument",
        116 => "flowChartTerminator",
        117 => "flowChartPreparation",
        118 => "flowChartManualInput",
        119 => "flowChartManualOperation",
        120 => "flowChartConnector",
        121 => "flowChartPunchedCard",
        122 => "flowChartPunchedTape",
        123 => "flowChartSummingJunction",
        124 => "flowChartOr",
        125 => "flowChartCollate",
        126 => "flowChartSort",
        127 => "flowChartExtract",
        128 => "flowChartMerge",
        130 => "flowChartOnlineStorage",
        131 => "flowChartMagneticTape",
        132 => "flowChartMagneticDisk",
        133 => "flowChartMagneticDrum",
        134 => "flowChartDisplay",
        135 => "flowChartDelay",
        176 => "flowChartAlternateProcess",
        177 => "flowChartOffpageConnector",
        178 => "callout1",
        179 => "accentCallout1",
        180 => "borderCallout1",
        181 => "accentBorderCallout1",
        182 => "leftRightUpArrow",
        183 => "sun",
        184 => "moon",
        185 => "bracketPair",
        186 => "bracePair",
        187 => "star4",
        188 => "doubleWave",
        189 => "actionButtonBlank",
        190 => "actionButtonHome",
        191 => "actionButtonHelp",
        192 => "actionButtonInformation",
        193 => "actionButtonForwardNext",
        194 => "actionButtonBackPrevious",
        195 => "actionButtonEnd",
        196 => "actionButtonBeginning",
        197 => "actionButtonReturn",
        198 => "actionButtonDocument",
        199 => "actionButtonSound",
        200 => "actionButtonMovie",
        _ => return None,
    })
}

/// A shape with what its records say.
#[derive(Default, Clone)]
pub struct Shape<'a> {
    pub id: u32,
    pub kind: u16,
    pub flags: u32,
    pub props: Props<'a>,
    /// Within its group: left, top, right, bottom.
    pub child_anchor: Option<[i32; 4]>,
    /// The anchor and data of the document it is in.
    pub anchor: Option<&'a [u8]>,
    pub data: Option<&'a [u8]>,
    pub text: Option<&'a [u8]>,
    /// For a group: its coordinates and what is in it.
    pub group: Option<([i32; 4], Vec<Shape<'a>>)>,
}

fn rect_at(d: &[u8]) -> [i32; 4] {
    [i32_at(d, 0), i32_at(d, 4), i32_at(d, 8), i32_at(d, 12)]
}

/// The shape in an `SpContainer`.
pub fn shape<'a>(r: &Record<'a>) -> Shape<'a> {
    let mut s = Shape::default();
    for c in records(r.body) {
        match c.kind {
            0xF00A => (s.id, s.flags, s.kind) = (u32_at(c.body, 0), u32_at(c.body, 4), c.instance),
            0xF009 => s.group = Some((rect_at(c.body), Vec::new())),
            0xF00B | 0xF121 | 0xF122 => s.props.add(&c),
            0xF00F => s.child_anchor = Some(rect_at(c.body)),
            0xF010 => s.anchor = Some(c.body),
            0xF011 => s.data = Some(c.body),
            0xF00D => s.text = Some(c.body),
            _ => {}
        }
    }
    s
}

/// The shapes in a group, or in a drawing.
pub fn shapes<'a>(r: &Record<'a>, depth: u8) -> Vec<Shape<'a>> {
    let mut out = Vec::new();
    for c in records(r.body) {
        match c.kind {
            0xF004 => out.push(shape(&c)),
            0xF003 if depth < 16 => {
                // The first shape in a group stands for the group itself.
                let mut v = shapes(&c, depth + 1);
                if v.first().is_some_and(|s| s.group.is_some()) {
                    let mut g = v.remove(0);
                    // The one that holds all of a drawing is not a group.
                    if g.flags & 4 != 0 {
                        out.append(&mut v);
                        continue;
                    }
                    if let Some((_, items)) = &mut g.group {
                        *items = v;
                    }
                    out.push(g);
                } else {
                    out.append(&mut v);
                }
            }
            _ => {}
        }
    }
    out
}

impl Shape<'_> {
    pub fn flipped(&self) -> (bool, bool) {
        (self.flags & 0x40 != 0, self.flags & 0x80 != 0)
    }

    pub fn hidden(&self) -> bool {
        self.props.flag(0x3BF, 1) == Some(true)
    }

    /// Clockwise, in degrees.
    pub fn turn(&self) -> f32 {
        self.props.int(4).unwrap_or(0) as f32 / 65536.0
    }

    /// The number of its picture.
    pub fn picture(&self) -> Option<usize> {
        self.props.get(0x104).filter(|n| *n > 0).map(|n| n as usize)
    }

    /// What is cut off the picture's sides: left, top, right, bottom.
    pub fn crop(&self) -> [f32; 4] {
        [0x102, 0x100, 0x103, 0x101].map(|p| self.props.int(p).unwrap_or(0) as f32 / 65536.0)
    }
}

/// Where to look up what drawings refer to.
pub struct Look<'a> {
    /// Colours by number, for those that name one.
    pub color: &'a dyn Fn(u32) -> [u8; 3],
    /// The id of a relationship to a picture, by its number.
    pub picture: &'a dyn Fn(usize) -> Option<String>,
}

/// A colour with its opacity; `at` is the property of the opacity.
fn color_xml(s: &mut String, v: u32, look: &Look, alpha: Option<u32>) {
    let _ = write!(s, "<srgbClr val=\"{}\">", hex((look.color)(v)));
    if let Some(a) = alpha.filter(|a| *a < 65536) {
        let _ = write!(s, "<alpha val=\"{}\"/>", a as u64 * 100_000 / 65536);
    }
    s.push_str("</srgbClr>");
}

/// The fill and line of a shape as elements of DrawingML.
pub fn paint(s: &mut String, x: &Shape, look: &Look, filled: bool, lined: bool) {
    let p = &x.props;
    let fill = p.flag(0x1BF, 4).unwrap_or(filled);
    if !fill {
        s.push_str("<noFill/>");
    } else {
        let fore = p.get(0x181).unwrap_or(0xFF_FFFF);
        let back = p.get(0x183).unwrap_or(0xFF_FFFF);
        let picture = p.get(0x186).filter(|n| *n > 0).and_then(|n| (look.picture)(n as usize));
        match (p.get(0x180).unwrap_or(0), picture) {
            (kind @ (2 | 3), Some(id)) => {
                let _ = write!(s, "<blipFill><blip r:embed=\"{id}\"/>{}</blipFill>", if kind == 2 { "<tile sx=\"100000\" sy=\"100000\"/>" } else { "<stretch/>" });
            }
            (kind @ 4..=7, _) => {
                // From the back colour at the ends to the fore colour at the focus.
                let focus = p.int(0x18C).unwrap_or(0) as f32 / 100.0;
                s.push_str("<gradFill><gsLst>");
                let mut stop = |at: f32, c: u32, a: u16| {
                    let _ = write!(s, "<gs pos=\"{}\">", (at * 100_000.0) as i64);
                    color_xml(s, c, look, p.get(a));
                    s.push_str("</gs>");
                };
                let table = p.data(0x197).filter(|d| d.len() > 6);
                let mut angle = p.int(0x18B).unwrap_or(0) as f32 / 65536.0;
                if let Some(t) = table {
                    for i in 0..(u16_at(t, 0) as usize).min(64) {
                        stop(u32_at(t, 6 + 8 * i + 4) as f32 / 65536.0, u32_at(t, 6 + 8 * i), 0x182);
                    }
                } else if focus.abs() < 0.01 {
                    stop(0.0, back, 0x184);
                    stop(1.0, fore, 0x182);
                } else if focus.abs() > 0.99 {
                    stop(0.0, fore, 0x182);
                    stop(1.0, back, 0x184);
                } else {
                    let (a, b) = if focus > 0.0 { (back, fore) } else { (fore, back) };
                    stop(0.0, a, 0x184);
                    stop(focus.abs(), b, 0x182);
                    stop(1.0, a, 0x184);
                }
                s.push_str("</gsLst>");
                if kind == 5 || kind == 6 {
                    s.push_str("<path path=\"circle\"><fillToRect l=\"50000\" t=\"50000\" r=\"50000\" b=\"50000\"/></path>");
                } else {
                    // Angles turn the other way, from straight down.
                    angle = (90.0 - angle).rem_euclid(360.0);
                    let _ = write!(s, "<lin ang=\"{}\"/>", (angle * 60_000.0) as i64);
                }
                s.push_str("</gradFill>");
            }
            _ => {
                s.push_str("<solidFill>");
                color_xml(s, fore, look, p.get(0x182));
                s.push_str("</solidFill>");
            }
        }
    }
    if !p.flag(0x1FF, 3).unwrap_or(lined) {
        s.push_str("<ln><noFill/></ln>");
        return;
    }
    let _ = write!(s, "<ln w=\"{}\"><solidFill>", p.get(0x1CB).unwrap_or(9525).min(20_116_800));
    color_xml(s, p.get(0x1C0).unwrap_or(0), look, p.get(0x1C1));
    s.push_str("</solidFill>");
    if let Some(d) = p.get(0x1CE).and_then(|d| ["solid", "sysDash", "sysDot", "sysDashDot", "sysDashDotDot", "dot", "dash", "lgDash", "dashDot", "lgDashDot", "lgDashDotDot"].get(d as usize)) {
        let _ = write!(s, "<prstDash val=\"{d}\"/>");
    }
    for (tag, kind, width, length) in [("headEnd", 0x1D0, 0x1D2, 0x1D3), ("tailEnd", 0x1D1, 0x1D4, 0x1D5)] {
        if let Some(k) = p.get(kind).and_then(|k| ["", "triangle", "stealth", "diamond", "oval", "arrow"].get(k as usize)).filter(|k| !k.is_empty()) {
            let size = |id: u16| ["sm", "med", "lg"][p.get(id).unwrap_or(1).min(2) as usize];
            let _ = write!(s, "<{tag} type=\"{k}\" w=\"{}\" len=\"{}\"/>", size(width), size(length));
        }
    }
    s.push_str("</ln>");
}

/// A shape's outline: a preset with its adjustments, or its own path.
pub fn geometry(s: &mut String, x: &Shape) {
    let p = &x.props;
    if let Some(path) = p.data(0x145) {
        if custom(s, x, path) {
            return;
        }
    }
    let name = preset(x.kind).unwrap_or("rect");
    let _ = write!(s, "<prstGeom prst=\"{name}\">");
    // Adjustments that mean the same in both.
    let a = |i: u16| p.int(0x147 + i);
    let share = |v: i32| v as i64 * 100_000 / 21_600;
    let one: Vec<(&str, i64)> = match x.kind {
        2 | 21 | 84 | 16 => a(0).map(|v| ("adj", share(v))).into_iter().collect(),
        5 => a(0).map(|v| ("adj", share(v))).into_iter().collect(),
        61..=63 => [a(0), a(1)].into_iter().flatten().zip(["adj1", "adj2"]).map(|(v, n)| (n, share(v) - 50_000)).collect(),
        _ => Vec::new(),
    };
    if !one.is_empty() {
        s.push_str("<avLst>");
        for (n, v) in one {
            let _ = write!(s, "<gd name=\"{n}\" fmla=\"val {v}\"/>");
        }
        s.push_str("</avLst>");
    }
    s.push_str("</prstGeom>");
}

/// Vertices and segments as a path of DrawingML.
fn custom(s: &mut String, x: &Shape, verts: &[u8]) -> bool {
    let p = &x.props;
    let (n, size) = (u16_at(verts, 0) as usize, u16_at(verts, 4));
    let point = |i: usize| -> (i32, i32) {
        if size == 8 { (i32_at(verts, 6 + 8 * i), i32_at(verts, 10 + 8 * i)) } else { (i16_at(verts, 6 + 4 * i) as i32, i16_at(verts, 8 + 4 * i) as i32) }
    };
    if n < 2 || n > 100_000 {
        return false;
    }
    let (l, t) = (p.int(0x140).unwrap_or(0), p.int(0x141).unwrap_or(0));
    let (r, b) = (p.int(0x142).unwrap_or(21_600), p.int(0x143).unwrap_or(21_600));
    let (w, h) = ((r - l).max(1), (b - t).max(1));
    let _ = write!(s, "<custGeom><pathLst><path w=\"{w}\" h=\"{h}\">");
    let pt = |s: &mut String, i: usize| {
        let (x, y) = point(i.min(n - 1));
        let _ = write!(s, "<pt x=\"{}\" y=\"{}\"/>", x.wrapping_sub(l), y.wrapping_sub(t));
    };
    let mut at = 0;
    let segments = p.data(0x146);
    match segments {
        Some(d) => {
            for i in 0..u16_at(d, 0) as usize {
                let v = u16_at(d, 6 + 2 * i);
                let count = (v & 0x1FFF) as usize;
                match v >> 13 {
                    0 => {
                        for _ in 0..count.max(1) {
                            if at >= n {
                                break;
                            }
                            s.push_str("<lnTo>");
                            pt(s, at);
                            s.push_str("</lnTo>");
                            at += 1;
                        }
                    }
                    1 => {
                        for _ in 0..count.max(1) {
                            if at + 2 >= n + 2 {
                                break;
                            }
                            s.push_str("<cubicBezTo>");
                            (0..3).for_each(|k| pt(s, at + k));
                            s.push_str("</cubicBezTo>");
                            at += 3;
                        }
                    }
                    2 => {
                        if at >= n {
                            break;
                        }
                        s.push_str("<moveTo>");
                        pt(s, at);
                        s.push_str("</moveTo>");
                        at += 1;
                    }
                    3 => s.push_str("<close/>"),
                    4 => {}
                    // Escapes: some take points, the others only switch things.
                    _ => match v >> 8 & 0x1F {
                        1..=6 => at += (v & 0xFF) as usize,
                        _ => {}
                    },
                }
            }
        }
        None => {
            let curves = matches!(p.get(0x144), Some(2 | 3));
            s.push_str("<moveTo>");
            pt(s, 0);
            s.push_str("</moveTo>");
            at = 1;
            while at < n {
                if curves && at + 2 < n {
                    s.push_str("<cubicBezTo>");
                    (0..3).for_each(|k| pt(s, at + k));
                    s.push_str("</cubicBezTo>");
                    at += 3;
                } else {
                    s.push_str("<lnTo>");
                    pt(s, at);
                    s.push_str("</lnTo>");
                    at += 1;
                }
            }
            if matches!(p.get(0x144), Some(1 | 3)) {
                s.push_str("<close/>");
            }
        }
    }
    s.push_str("</path></pathLst></custGeom>");
    true
}

/// Text art, as its string in a font.
pub fn art_text(x: &Shape) -> Option<(String, String, f32, bool, bool)> {
    let t = x.props.text(0xC0)?;
    let font = x.props.text(0xC5).unwrap_or_else(|| "Arial".into());
    let size = x.props.int(0xC3).unwrap_or(36 << 16) as f32 / 65536.0;
    Some((t, font, size, x.props.flag(0xFF, 5) == Some(true), x.props.flag(0xFF, 4) == Some(true)))
}

/// `xfrm` with the place, size, turn and flips of a shape in points.
pub fn xfrm(s: &mut String, x: &Shape, [l, t, r, b]: [f32; 4]) {
    let (fh, fv) = x.flipped();
    let mut turn = x.turn().rem_euclid(360.0);
    if turn.is_nan() {
        turn = 0.0;
    }
    let (mut l, mut t, mut w, mut h) = (l, t, r - l, b - t);
    // Boxes of shapes turned on their side are given as if upright.
    if (45.0..135.0).contains(&turn) || (225.0..315.0).contains(&turn) {
        let (cx, cy) = (l + w / 2.0, t + h / 2.0);
        (w, h) = (h, w);
        (l, t) = (cx - w / 2.0, cy - h / 2.0);
    }
    let _ = write!(
        s,
        "<xfrm rot=\"{}\"{}{}><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/>",
        (turn * 60_000.0) as i64,
        if fh { " flipH=\"1\"" } else { "" },
        if fv { " flipV=\"1\"" } else { "" },
        emu(l),
        emu(t),
        emu(w),
        emu(h)
    );
    if let Some((g, _)) = &x.group {
        let _ = write!(s, "<chOff x=\"{}\" y=\"{}\"/><chExt cx=\"{}\" cy=\"{}\"/>", g[0], g[1], (g[2] - g[0]).max(1), (g[3] - g[1]).max(1));
    }
    s.push_str("</xfrm>");
}

/// The whole drawing of a shape for a Word document: `text` gives the
/// paragraphs in it.
pub fn word_drawing(x: &Shape, at: [f32; 4], unit: f32, word: &mut Word, pics: &[Option<u32>], text: &mut dyn FnMut(&mut Word, &Shape) -> Option<String>) -> String {
    let mut s = String::new();
    let color = |v: u32| if v >> 24 == 8 { [0; 3] } else { [v as u8, (v >> 8) as u8, (v >> 16) as u8] };
    let picture = |n: usize| pics.get(n - 1).copied().flatten().map(|id| format!("r{id}"));
    let look = Look { color: &color, picture: &picture };
    if let Some((_, items)) = &x.group {
        s.push_str("<wgp><grpSpPr>");
        xfrm(&mut s, x, at);
        s.push_str("</grpSpPr>");
        for i in items.iter().filter(|i| !i.hidden()) {
            let Some(c) = i.child_anchor else { continue };
            // Children are measured in the group's own units.
            let inner = word_drawing(i, c.map(|v| v as f32 * unit), unit, word, pics, text);
            s.push_str(&if i.group.is_some() { inner.replacen("<wgp>", "<grpSp>", 1).trim_end_matches("</wgp>").to_string() + "</grpSp>" } else { inner });
        }
        s.push_str("</wgp>");
        return s;
    }
    if let Some(id) = x.picture().and_then(picture) {
        let c = x.crop().map(|c| (c * 100_000.0) as i64);
        let _ = write!(s, "<pic><blipFill><blip r:embed=\"{id}\"/><srcRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/><stretch/></blipFill><spPr>", c[0], c[1], c[2], c[3]);
        xfrm(&mut s, x, at);
        s.push_str("<prstGeom prst=\"rect\"/>");
        paint(&mut s, x, &look, false, false);
        s.push_str("</spPr></pic>");
        return s;
    }
    let content = text(word, x);
    s.push_str("<wsp><spPr>");
    xfrm(&mut s, x, at);
    geometry(&mut s, x);
    paint(&mut s, x, &look, !matches!(x.kind, 19 | 20 | 32..=40 | 85..=88), true);
    s.push_str("</spPr>");
    if let Some(c) = content {
        let i = [(0x82, 45_720), (0x83, 91_440), (0x84, 45_720), (0x81, 91_440)].map(|(p, d)| x.props.int(p).unwrap_or(d));
        let anchor = match x.props.get(0x87) {
            Some(1 | 4) => "ctr",
            Some(2 | 5) => "b",
            _ => "t",
        };
        let turn = match x.props.get(0x88) {
            Some(1 | 3 | 5) => " vert=\"vert\"",
            Some(2) => " vert=\"vert270\"",
            _ => "",
        };
        let _ = write!(
            s,
            "<txbx><txbxContent>{c}</txbxContent></txbx><bodyPr tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" lIns=\"{}\" anchor=\"{anchor}\"{turn}>{}</bodyPr>",
            i[0],
            i[1],
            i[2],
            i[3],
            if x.props.flag(0xBF, 1) == Some(true) { "<spAutoFit/>" } else { "" }
        );
    }
    s.push_str("</wsp>");
    s
}

/// The drawing of a shape for a sheet or a slide: `text` gives its
/// `txBody`, `object` what is shown in place of the shape.
pub fn plain_drawing(x: &Shape, at: [f32; 4], unit: f32, look: &Look, text: &mut dyn FnMut(&Shape) -> Option<String>, object: &mut dyn FnMut(&Shape) -> Option<String>) -> String {
    let mut s = String::new();
    if let Some((_, items)) = &x.group {
        s.push_str("<grpSp><grpSpPr>");
        xfrm(&mut s, x, at);
        s.push_str("</grpSpPr>");
        for i in items.iter().filter(|i| !i.hidden()) {
            let Some(c) = i.child_anchor else { continue };
            s.push_str(&plain_drawing(i, c.map(|v| v as f32 * unit), unit, look, text, object));
        }
        s.push_str("</grpSp>");
        return s;
    }
    if let Some(o) = object(x) {
        return o;
    }
    if let Some(id) = x.picture().and_then(look.picture) {
        let c = x.crop().map(|c| (c * 100_000.0) as i64);
        let _ = write!(s, "<pic><blipFill><blip r:embed=\"{id}\"/><srcRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/><stretch/></blipFill><spPr>", c[0], c[1], c[2], c[3]);
        xfrm(&mut s, x, at);
        s.push_str("<prstGeom prst=\"rect\"/>");
        paint(&mut s, x, look, false, false);
        s.push_str("</spPr></pic>");
        return s;
    }
    s.push_str("<sp><spPr>");
    xfrm(&mut s, x, at);
    geometry(&mut s, x);
    paint(&mut s, x, look, !matches!(x.kind, 19 | 20 | 32..=40 | 85..=88), x.kind != 202 || x.props.flag(0x1FF, 3).is_some());
    s.push_str("</spPr>");
    if let Some(t) = text(x) {
        s.push_str(&t);
    }
    s.push_str("</sp>");
    s
}

/// `bodyPr` with the insets, anchor and wrapping of a shape's text.
pub fn body_props(x: &Shape) -> String {
    let i = [(0x82, 45_720), (0x83, 91_440), (0x84, 45_720), (0x81, 91_440)].map(|(p, d)| x.props.int(p).unwrap_or(d));
    let (anchor, center) = match x.props.get(0x87) {
        Some(1) => ("ctr", false),
        Some(2) => ("b", false),
        Some(3) => ("t", true),
        Some(4) => ("ctr", true),
        Some(5) => ("b", true),
        _ => ("t", false),
    };
    let turn = match x.props.get(0x88) {
        Some(1 | 3 | 5) => " vert=\"vert\"",
        Some(2) => " vert=\"vert270\"",
        _ => "",
    };
    format!(
        "<bodyPr tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" lIns=\"{}\" anchor=\"{anchor}\" anchorCtr=\"{}\"{turn}{}/>",
        i[0],
        i[1],
        i[2],
        i[3],
        center as u8,
        if x.props.get(0x85) == Some(2) { " wrap=\"none\"" } else { "" }
    )
}
