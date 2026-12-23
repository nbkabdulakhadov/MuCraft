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
                let mut n = v as usize;
                // Arrays have a header that may not be in their size.
                let array = matches!(id & 0x3FFF, 0x145 | 0x146 | 0x151 | 0x152 | 0x155..=0x157 | 0x197 | 0x1CF | 0x383 | 0x3A0);
                if array && n > 0 {
                    let size = match u16_at(r.body, at + 4) {
                        0xFFF0 => 4,
                        s => s as usize,
                    };
                    if size * u16_at(r.body, at) as usize == n {
                        n += 6;
                    }
                }
                let d = r.body.get(at..at.saturating_add(n).min(r.body.len())).unwrap_or(&[]);
                at = at.saturating_add(n);
                d
            } else {
                &[]
            };
            let id = id & 0x3FFF;
            // Groups of flags come in parts.
            let before = if id & 0x3F == 0x3F { self.get(id).unwrap_or(0) } else { 0 };
            let own = v >> 16 | v >> 16 << 16;
            self.0.insert(id, (if id & 0x3F == 0x3F { v & own | before & !own } else { v }, data));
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

    /// Replaces the properties in a range by those of another shape.
    pub fn replace(&mut self, from: &Props<'a>, ids: std::ops::RangeInclusive<u16>) {
        self.0.retain(|k, _| !ids.contains(k));
        self.0.extend(from.0.iter().filter(|(k, _)| ids.contains(k)).map(|(k, v)| (*k, *v)));
    }

    pub fn set(&mut self, id: u16, v: u32) {
        self.0.insert(id, (v, &[]));
    }

    /// Takes over what is not set here; of groups of flags, each flag.
    pub fn inherit(&mut self, from: &Props<'a>) {
        for (k, v) in &from.0 {
            let e = self.0.entry(*k).or_insert(*v);
            if k & 0x3F == 0x3F {
                let own = e.0 >> 16;
                let own = own | own << 16;
                e.0 = e.0 & own | v.0 & !own;
            }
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

/// Colours that are given as changes of others, or as those of windows.
fn derived(p: &Props, look: &Look, v: u32, depth: u8) -> [u8; 3] {
    if v >> 24 & 0x10 == 0 || depth > 3 {
        return if v >> 24 & 0x10 == 0 { (look.color)(v) } else { [0; 3] };
    }
    let of = |id: u16, d: u32| derived(p, look, p.get(id).unwrap_or(d), depth + 1);
    let lined = p.flag(0x1FF, 3) != Some(false);
    let mut c = match v & 0xFF {
        0xF0 | 0xF4 => of(0x181, 0xFF_FFFF),
        0xF1 if lined => of(0x1C0, 0),
        0xF1 => of(0x181, 0xFF_FFFF),
        0xF2 => of(0x1C0, 0),
        0xF3 => of(0x201, 0x80_8080),
        0xF5 => of(0x183, 0xFF_FFFF),
        0xF6 => of(0x1C2, 0xFF_FFFF),
        0xF7 if p.flag(0x1BF, 4) != Some(false) => of(0x181, 0xFF_FFFF),
        0xF7 => of(0x1C0, 0),
        2 | 4 | 5 | 7 | 17 => [255; 3],
        0 | 12 | 16 | 19 => [212, 208, 200],
        3 | 6 => [10, 36, 106],
        8 | 10 | 11 => [128; 3],
        13 => [255, 255, 225],
        _ => [0; 3],
    };
    if v & 0x8000 != 0 {
        c = [((c[0] as u32 * 77 + c[1] as u32 * 151 + c[2] as u32 * 28) >> 8) as u8; 3];
    }
    let k = v >> 16 & 0xFF;
    c = c.map(|c| {
        let c = c as u32;
        let n = match v >> 8 & 0xF {
            1 => c * k / 255,
            2 => 255 - (255 - c) * k / 255,
            3 => c + k,
            4 => c.saturating_sub(k),
            5 => k.saturating_sub(c),
            6 => 255 * (c >= k) as u32,
            _ => c,
        };
        n.min(255) as u8
    });
    match v >> 13 & 3 {
        1 => c.map(|c| 255 - c),
        2 => c.map(|c| c ^ 0x80),
        _ => c,
    }
}

/// The fill and line of a shape as elements of DrawingML.
pub fn paint(s: &mut String, x: &Shape, look: &Look, filled: bool, lined: bool) {
    let p = &x.props;
    let color = |v: u32| derived(p, look, v, 0);
    let look = &Look { color: &color, picture: look.picture };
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

/// A shape's outline: a preset with its adjustments, or its own path. The
/// box is as `xfrm` gives it.
pub fn geometry(s: &mut String, x: &Shape, at: [f32; 4]) {
    let p = &x.props;
    if let Some(path) = p.data(0x145) {
        if custom(s, x, path) {
            return;
        }
    }
    if x.kind == 8 {
        // These are wide at the top, those of DrawingML at the bottom.
        let a = p.int(0x147).unwrap_or(5400).clamp(0, 10_800);
        let _ = write!(s, "<custGeom><pathLst><path w=\"21600\" h=\"21600\"><moveTo><pt x=\"0\" y=\"0\"/></moveTo><lnTo><pt x=\"21600\" y=\"0\"/></lnTo><lnTo><pt x=\"{}\" y=\"21600\"/></lnTo><lnTo><pt x=\"{a}\" y=\"21600\"/></lnTo><close/></path></pathLst></custGeom>", 21_600 - a);
        return;
    }
    let name = preset(x.kind).unwrap_or("rect");
    let _ = write!(s, "<prstGeom prst=\"{name}\">");
    let (w, h) = ((at[2] - at[0]).abs().max(0.01) as f64, (at[3] - at[1]).abs().max(0.01) as f64);
    let side = w.min(h);
    let a = |i: u16, d: i32| p.int(0x147 + i).unwrap_or(d) as f64;
    // Parts of the square of 21600 units, as shares of the box or of its
    // shorter side.
    let share = |v: f64| v / 21_600.0 * 100_000.0;
    let (wide, high) = (|v: f64| share(v) * w / side, |v: f64| share(v) * h / side);
    let angle = |v: f64| v / 65_536.0;
    let adjust: Vec<f64> = match x.kind {
        _ if (0x147..0x150).all(|i| p.get(i).is_none()) => Vec::new(),
        2 | 5 | 10 | 11 | 16 | 21 | 23 | 57 | 84 | 184 | 185 | 186 => vec![share(a(0, if x.kind == 184 { 10_800 } else { 5400 }))],
        7 | 9 => vec![wide(a(0, 5400))],
        22 => vec![high(a(0, 5400))],
        15 | 55 => vec![wide(21_600.0 - a(0, 16_200))],
        65 => vec![share(21_600.0 - a(0, 18_900))],
        183 => vec![share(a(0, 5400))],
        13 | 93 | 94 => vec![share(21_600.0 - 2.0 * a(1, 5400)), wide(21_600.0 - a(0, 16_200))],
        66 => vec![share(21_600.0 - 2.0 * a(1, 5400)), wide(a(0, 5400))],
        67 => vec![share(21_600.0 - 2.0 * a(1, 5400)), high(21_600.0 - a(0, 16_200))],
        68 => vec![share(21_600.0 - 2.0 * a(1, 5400)), high(a(0, 5400))],
        69 => vec![share(21_600.0 - 2.0 * a(1, 5400)), wide(a(0, 4320))],
        70 => vec![share(21_600.0 - 2.0 * a(0, 5400)), high(a(1, 4320))],
        85 | 86 => vec![high(a(0, 1800))],
        87 | 88 => vec![high(a(0, 1800)), share(a(1, 10_800))],
        61..=63 | 106 => vec![share(a(0, 1350)) - 50_000.0, share(a(1, 25_920)) - 50_000.0],
        187 | 59 | 92 | 60 | 58 => vec![share(10_800.0 - a(0, 8100))],
        95 => vec![angle(a(0, 11_796_480)).rem_euclid(360.0) * 60_000.0, (180.0 - angle(a(0, 11_796_480))).rem_euclid(360.0) * 60_000.0, share(10_800.0 - a(1, 5400))],
        19 => vec![angle(a(0, -5_898_240)).rem_euclid(360.0) * 60_000.0, angle(a(1, 0)).rem_euclid(360.0) * 60_000.0],
        32..=40 => (0..3).map_while(|i| p.int(0x147 + i)).map(|v| share(v as f64)).collect(),
        96 => vec![(a(0, 17_520) - 16_515.0) / 1005.0 * 4653.0],
        53 => vec![share(21_600.0 - a(1, 18_900)), share(21_600.0 - 2.0 * a(0, 5400))],
        54 => vec![share(a(1, 2700)), share(21_600.0 - 2.0 * a(0, 5400))],
        _ => Vec::new(),
    };
    if !adjust.is_empty() {
        s.push_str("<avLst>");
        for v in adjust {
            let _ = write!(s, "<gd fmla=\"val {}\"/>", v as i64);
        }
        s.push_str("</avLst>");
    }
    s.push_str("</prstGeom>");
}

/// The formulas in the outlines of shapes.
struct Guides<'a, 'p> {
    p: &'p Props<'a>,
    d: &'a [u8],
    done: Vec<Option<f64>>,
    /// An adjustment that is not given was needed.
    lost: bool,
}

impl Guides<'_, '_> {
    fn value(&mut self, v: u16, calculated: bool, depth: u8) -> f64 {
        if !calculated {
            return v as i16 as f64;
        }
        match v {
            0x140 | 0x141 => self.p.int(v).unwrap_or(0) as f64,
            0x142 | 0x143 => self.p.int(v).unwrap_or(21_600) as f64,
            0x147..=0x150 => {
                let a = self.p.int(v);
                self.lost |= a.is_none();
                a.unwrap_or(0) as f64
            }
            0x400..=0x4F0 => self.get((v - 0x400) as usize, depth + 1),
            0x4F8 | 0x4FC => 21_600.0,
            0x4F9 | 0x4FD => 21_600.0,
            _ => 0.0,
        }
    }

    fn get(&mut self, i: usize, depth: u8) -> f64 {
        if depth > 60 || i >= self.done.len() {
            return 0.0;
        }
        if let Some(v) = self.done[i] {
            return v;
        }
        let at = 6 + 8 * i;
        let op = u16_at(self.d, at);
        let v = |n: u16, me: &mut Self| me.value(u16_at(me.d, at + 2 + 2 * n as usize), op >> (13 + n) & 1 == 1, depth);
        let (a, b, c) = (v(0, self), v(1, self), v(2, self));
        let rad = |v: f64| (v / 65_536.0).to_radians();
        let div = |a: f64, b: f64| if b == 0.0 { a } else { a / b };
        let r = match op & 0x1FFF {
            0 => a + b - c,
            1 => div(a * b, c),
            2 => (a + b) / 2.0,
            3 => a.abs(),
            4 => a.min(b),
            5 => a.max(b),
            6 => if a > 0.0 { b } else { c },
            7 => (a * a + b * b + c * c).sqrt(),
            8 => b.atan2(a).to_degrees() * 65_536.0,
            9 => a * rad(b).sin(),
            10 => a * rad(b).cos(),
            11 => a * c.atan2(b).cos(),
            12 => a * c.atan2(b).sin(),
            13 => a.max(0.0).sqrt(),
            14 => a + (b - c) * 65_536.0,
            15 => c * (1.0 - div(a, b).powi(2)).max(0.0).sqrt(),
            16 => a * rad(b).tan(),
            _ => a,
        };
        let r = if r.is_finite() { r.clamp(-1e9, 1e9) } else { 0.0 };
        self.done[i] = Some(r);
        r
    }
}

/// The outline a shape has of its own.
fn custom(out: &mut String, x: &Shape, verts: &[u8]) -> bool {
    let p = &x.props;
    let (n, size) = (u16_at(verts, 0) as usize, u16_at(verts, 4));
    let known = preset(x.kind).is_some_and(|k| k != "rect");
    if n < 2 || known && p.data(0x146).is_none() && p.get(0x144).is_none() {
        return false;
    }
    // Short coordinates have no sign in wide spaces.
    let wide = p.int(0x142).max(p.int(0x143)).unwrap_or(0) > 0x7FFF;
    let formulas = p.data(0x156).unwrap_or(&[]);
    let mut g = Guides { p, d: formulas, done: vec![None; (u16_at(formulas, 0) as usize).min(formulas.len() / 8)], lost: false };
    let points: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            if size != 8 && wide {
                return (u16_at(verts, 6 + 4 * i) as f64, u16_at(verts, 8 + 4 * i) as f64);
            }
            if size != 8 {
                return (i16_at(verts, 6 + 4 * i) as f64, i16_at(verts, 8 + 4 * i) as f64);
            }
            let mut v = |at: usize| match u32_at(verts, at) {
                v @ 0x8000_0000..=0x8000_0FFF => g.get((v & 0xFFF) as usize, 0),
                v => v as i32 as f64,
            };
            (v(6 + 8 * i), v(10 + 8 * i))
        })
        .collect();
    if g.lost && known {
        return false;
    }
    let (l, t) = (p.int(0x140).unwrap_or(0), p.int(0x141).unwrap_or(0));
    let (r, b) = (p.int(0x142).unwrap_or(21_600), p.int(0x143).unwrap_or(21_600));
    let (mut l, mut t) = (l as f64, t as f64);
    let (mut w, mut h) = (r as f64 - l, b as f64 - t);
    if w <= 0.0 || h <= 0.0 {
        // Without a space of its own it is that of the points.
        let (a, b) = points.iter().fold(((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)), |(a, b), p| ((a.0.min(p.0), a.1.min(p.1)), (b.0.max(p.0), b.1.max(p.1))));
        (l, t, w, h) = (a.0, a.1, b.0 - a.0, b.1 - a.1);
    }
    let (w, h) = (w.max(1.0) as i64, h.max(1.0) as i64);
    let mut o = Outline { s: String::new(), at: (0.0, 0.0), org: (l, t) };
    let point = |i: usize| points[i.min(n - 1)];
    let mut at = 0;
    let (mut filled, mut stroked) = (true, true);
    out.push_str("<custGeom><pathLst>");
    let mut flush = |o: &mut Outline, filled: &mut bool, stroked: &mut bool| {
        if !o.s.is_empty() {
            let _ = write!(out, "<path w=\"{w}\" h=\"{h}\"{}{}>{}</path>", if *filled { "" } else { " fill=\"none\"" }, if *stroked { "" } else { " stroke=\"0\"" }, o.s);
        }
        o.s.clear();
        (*filled, *stroked) = (true, true);
    };
    match p.data(0x146) {
        Some(d) => {
            for i in 0..u16_at(d, 0) as usize {
                let v = u16_at(d, 6 + 2 * i);
                let count = ((v & 0x1FFF) as usize).max(1);
                if at >= n && !matches!(v >> 13, 3..=5) {
                    break;
                }
                match v >> 13 {
                    0 => {
                        for k in at..(at + count).min(n) {
                            o.line(point(k));
                        }
                        at += count;
                    }
                    1 => {
                        for _ in 0..count {
                            if at >= n {
                                break;
                            }
                            o.curve(point(at), point(at + 1), point(at + 2));
                            at += 3;
                        }
                    }
                    2 => {
                        o.start(point(at));
                        at += 1;
                    }
                    3 => o.s.push_str("<close/>"),
                    4 => flush(&mut o, &mut filled, &mut stroked),
                    _ => {
                        let (op, count) = (v >> 8 & 0x1F, (v & 0xFF) as usize);
                        match op {
                            // A centre, radii, and where to start and how far.
                            1 | 2 => {
                                for k in (at..(at + count).min(n)).step_by(3) {
                                    let (c, r, a) = (point(k), point(k + 1), point(k + 2));
                                    o.ellipse(c, r, -(a.0 / 65_536.0).to_radians(), -(a.1 / 65_536.0).to_radians(), op == 1);
                                }
                            }
                            // A box, and points in the directions of the ends.
                            3..=6 => {
                                for k in (at..(at + count).min(n)).step_by(4) {
                                    let (a, b) = (point(k), point(k + 1));
                                    let c = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                                    let r = (((b.0 - a.0) / 2.0).abs(), ((b.1 - a.1) / 2.0).abs());
                                    let angle = |p: (f64, f64)| ((p.1 - c.1) / r.1.max(1e-6)).atan2((p.0 - c.0) / r.0.max(1e-6));
                                    let (from, to) = (angle(point(k + 2)), angle(point(k + 3)));
                                    let turn = std::f64::consts::TAU;
                                    let mut sweep = (to - from).rem_euclid(turn);
                                    if op < 5 {
                                        sweep -= turn;
                                    } else if sweep < 1e-9 {
                                        sweep = turn;
                                    }
                                    o.ellipse(c, r, from, sweep, op % 2 == 1);
                                }
                            }
                            // Quarters of ellipses that start along x or y.
                            7 | 8 => {
                                for (i, k) in (at..(at + count).min(n)).enumerate() {
                                    let (a, b) = (o.at, point(k));
                                    let q = 0.552_284_75;
                                    if (i % 2 == 0) == (op == 7) {
                                        o.curve((a.0 + q * (b.0 - a.0), a.1), (b.0, b.1 - q * (b.1 - a.1)), b);
                                    } else {
                                        o.curve((a.0, a.1 + q * (b.1 - a.1)), (b.0 - q * (b.0 - a.0), b.1), b);
                                    }
                                }
                            }
                            9 => {
                                for k in (at..(at + count).min(n)).step_by(2) {
                                    let (a, c, b) = (o.at, point(k), point(k + 1));
                                    let mix = |p: (f64, f64)| (p.0 + (c.0 - p.0) * 2.0 / 3.0, p.1 + (c.1 - p.1) * 2.0 / 3.0);
                                    o.curve(mix(a), mix(b), b);
                                }
                            }
                            10 => filled = false,
                            11 => stroked = false,
                            _ => {}
                        }
                        if op < 10 {
                            at += count;
                        }
                    }
                }
            }
        }
        None => {
            let curves = matches!(p.get(0x144), Some(2 | 3));
            o.start(point(0));
            at = 1;
            while at < n {
                if curves && at + 2 < n {
                    o.curve(point(at), point(at + 1), point(at + 2));
                    at += 3;
                } else {
                    o.line(point(at));
                    at += 1;
                }
            }
            if matches!(p.get(0x144), Some(1 | 3)) {
                o.s.push_str("<close/>");
            }
        }
    }
    flush(&mut o, &mut filled, &mut stroked);
    out.push_str("</pathLst></custGeom>");
    true
}

/// The elements of a path as they get written.
struct Outline {
    s: String,
    at: (f64, f64),
    org: (f64, f64),
}

impl Outline {
    fn point(&mut self, p: (f64, f64)) {
        self.at = p;
        let _ = write!(self.s, "<pt x=\"{}\" y=\"{}\"/>", (p.0 - self.org.0).round() as i64, (p.1 - self.org.1).round() as i64);
    }

    fn start(&mut self, p: (f64, f64)) {
        self.s.push_str("<moveTo>");
        self.point(p);
        self.s.push_str("</moveTo>");
    }

    fn line(&mut self, p: (f64, f64)) {
        if self.s.is_empty() {
            return self.start(p);
        }
        self.s.push_str("<lnTo>");
        self.point(p);
        self.s.push_str("</lnTo>");
    }

    fn curve(&mut self, a: (f64, f64), b: (f64, f64), c: (f64, f64)) {
        if self.s.is_empty() {
            self.start(self.at);
        }
        self.s.push_str("<cubicBezTo>");
        for p in [a, b, c] {
            self.point(p);
        }
        self.s.push_str("</cubicBezTo>");
    }

    /// Part of an ellipse: angles in radians, clockwise.
    fn ellipse(&mut self, c: (f64, f64), r: (f64, f64), from: f64, sweep: f64, joined: bool) {
        let on = |a: f64| (c.0 + r.0 * a.cos(), c.1 + r.1 * a.sin());
        if joined {
            self.line(on(from));
        } else {
            self.start(on(from));
        }
        let sweep = sweep.clamp(-std::f64::consts::TAU, std::f64::consts::TAU);
        let n = (sweep.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0);
        let (d, k) = (sweep / n, 4.0 / 3.0 * (sweep / n / 4.0).tan());
        for i in 0..n as usize {
            let (a, b) = (from + d * i as f64, from + d * (i + 1) as f64);
            let (p, q) = (on(a), on(b));
            self.curve((p.0 - k * r.0 * a.sin(), p.1 + k * r.1 * a.cos()), (q.0 + k * r.0 * b.sin(), q.1 - k * r.1 * b.cos()), q);
        }
    }
}

/// Text art, as its string in a font.
pub fn art_text(x: &Shape) -> Option<(String, String, f32, bool, bool)> {
    let t = x.props.text(0xC0)?;
    let font = x.props.text(0xC5).unwrap_or_else(|| "Arial".into());
    let size = x.props.int(0xC3).unwrap_or(36 << 16) as f32 / 65536.0;
    Some((t, font, size, x.props.flag(0xFF, 5) == Some(true), x.props.flag(0xFF, 4) == Some(true)))
}

/// `xfrm` with the place, size, turn and flips of a shape in points.
/// Returns its box as it is before the turn.
pub fn xfrm(s: &mut String, x: &Shape, [l, t, r, b]: [f32; 4]) -> [f32; 4] {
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
    if x.group.is_some() {
        let _ = write!(s, "<chOff x=\"{}\" y=\"{}\"/><chExt cx=\"{}\" cy=\"{}\"/>", emu(l), emu(t), emu(w), emu(h));
    }
    s.push_str("</xfrm>");
    [l, t, l + w, t + h]
}

/// Where a shape in a group is, when the group has a box: groups measure
/// what is in them in units of their own.
pub fn inside(group: [i32; 4], at: [f32; 4], c: [i32; 4]) -> [f32; 4] {
    let map = |v: i32, i: usize| {
        let (from, size) = (group[i] as f32, group[i + 2] as f32 - group[i] as f32);
        at[i] + if size == 0.0 { 0.0 } else { (v as f32 - from) * (at[i + 2] - at[i]) / size }
    };
    [map(c[0], 0), map(c[1], 1), map(c[2], 0), map(c[3], 1)]
}

/// The whole drawing of a shape for a Word document: `text` gives the
/// paragraphs in it.
pub fn word_drawing(x: &Shape, at: [f32; 4], word: &mut Word, pics: &[Option<u32>], text: &mut dyn FnMut(&mut Word, &Shape) -> Option<String>) -> String {
    let mut s = String::new();
    let color = |v: u32| if v >> 24 == 8 { [0; 3] } else { [v as u8, (v >> 8) as u8, (v >> 16) as u8] };
    let picture = |n: usize| pics.get(n - 1).copied().flatten().map(|id| format!("r{id}"));
    let look = Look { color: &color, picture: &picture };
    if let Some((g, items)) = &x.group {
        s.push_str("<wgp><grpSpPr>");
        let at = xfrm(&mut s, x, at);
        s.push_str("</grpSpPr>");
        for i in items.iter().filter(|i| !i.hidden()) {
            let Some(c) = i.child_anchor else { continue };
            let inner = word_drawing(i, inside(*g, at, c), word, pics, text);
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
    let at = xfrm(&mut s, x, at);
    geometry(&mut s, x, at);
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
pub fn plain_drawing(x: &Shape, at: [f32; 4], look: &Look, text: &mut dyn FnMut(&Shape) -> Option<String>, object: &mut dyn FnMut(&Shape) -> Option<String>) -> String {
    let mut s = String::new();
    if let Some((g, items)) = &x.group {
        s.push_str("<grpSp><grpSpPr>");
        let at = xfrm(&mut s, x, at);
        s.push_str("</grpSpPr>");
        for i in items.iter().filter(|i| !i.hidden()) {
            let Some(c) = i.child_anchor else { continue };
            s.push_str(&plain_drawing(i, inside(*g, at, c), look, text, object));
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
    let at = xfrm(&mut s, x, at);
    geometry(&mut s, x, at);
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
    let spin = match x.props.get(0x89) {
        Some(n @ 1..=3) => format!(" rot=\"{}\"", n * 5_400_000),
        _ => String::new(),
    };
    format!(
        "<bodyPr tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" lIns=\"{}\" anchor=\"{anchor}\" anchorCtr=\"{}\"{turn}{spin}{}/>",
        i[0],
        i[1],
        i[2],
        i[3],
        center as u8,
        if x.props.get(0x85) == Some(2) { " wrap=\"none\"" } else { "" }
    )
}
