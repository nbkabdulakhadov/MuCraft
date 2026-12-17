//! Colour spaces (ISO 32000-1 §8.6) with conversion to sRGB.

use super::function::Function;
use super::icc::{default_cmyk, IccTransform};
use crate::pdf::document::Document;
use crate::pdf::object::{Dict, Object};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    Lab { wp: [f32; 3], range: [f32; 4] },
    Indexed { base: Arc<ColorSpace>, hival: usize, lookup: Arc<Vec<u8>> },
    Separation { alt: Arc<ColorSpace>, func: Option<Arc<Function>>, none: bool, colorant: Arc<str> },
    DeviceN { n: usize, alt: Arc<ColorSpace>, func: Option<Arc<Function>>, none: bool, colorants: Arc<Vec<String>> },
    Pattern(Option<Arc<ColorSpace>>),
    /// ICC-based colour space with a usable profile.
    Icc { n: usize, t: Arc<IccTransform> },
}

impl ColorSpace {
    pub fn n(&self) -> usize {
        match self {
            ColorSpace::Gray => 1,
            ColorSpace::Rgb => 3,
            ColorSpace::Cmyk => 4,
            ColorSpace::Lab { .. } => 3,
            ColorSpace::Indexed { .. } => 1,
            ColorSpace::Separation { .. } => 1,
            ColorSpace::DeviceN { n, .. } => *n,
            ColorSpace::Pattern(u) => u.as_ref().map(|c| c.n()).unwrap_or(0),
            ColorSpace::Icc { n, .. } => *n,
        }
    }

    pub fn is_pattern(&self) -> bool {
        matches!(self, ColorSpace::Pattern(_))
    }

    pub fn is_indexed(&self) -> bool {
        matches!(self, ColorSpace::Indexed { .. })
    }

    /// Initial colour after selecting this space (§8.6.8).
    pub fn initial(&self) -> Vec<f32> {
        match self {
            ColorSpace::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            ColorSpace::Lab { range, .. } => vec![0.0, 0f32.clamp(range[0], range[1]), 0f32.clamp(range[2], range[3])],
            ColorSpace::Separation { .. } => vec![1.0],
            ColorSpace::DeviceN { n, .. } => vec![1.0; *n],
            ColorSpace::Indexed { .. } => vec![0.0],
            c => vec![0.0; c.n()],
        }
    }

    /// Default image /Decode ranges for `bpc` bits per component.
    pub fn default_decode(&self, bpc: u32) -> Vec<(f32, f32)> {
        match self {
            ColorSpace::Indexed { .. } => vec![(0.0, ((1u32 << bpc.min(16)) - 1) as f32)],
            ColorSpace::Lab { range, .. } => vec![(0.0, 100.0), (range[0], range[1]), (range[2], range[3])],
            c => vec![(0.0, 1.0); c.n()],
        }
    }

    /// True for spaces whose /None separation means "paint nothing".
    pub fn is_none_separation(&self) -> bool {
        matches!(self, ColorSpace::Separation { none: true, .. } | ColorSpace::DeviceN { none: true, .. })
    }

    pub fn to_rgb(&self, c: &[f32]) -> [f32; 3] {
        let g = |i: usize| c.get(i).copied().unwrap_or(0.0);
        match self {
            ColorSpace::Gray => {
                let v = g(0).clamp(0.0, 1.0);
                [v, v, v]
            }
            ColorSpace::Rgb => [g(0).clamp(0.0, 1.0), g(1).clamp(0.0, 1.0), g(2).clamp(0.0, 1.0)],
            ColorSpace::Cmyk => cmyk_to_rgb(g(0), g(1), g(2), g(3)),
            ColorSpace::Lab { .. } => lab_to_rgb(g(0), g(1), g(2)),
            ColorSpace::Indexed { base, hival, lookup } => {
                let i = (g(0).round().max(0.0) as usize).min(*hival);
                let n = base.n();
                let mut comps = [0f32; 32];
                for k in 0..n.min(32) {
                    comps[k] = *lookup.get(i * n + k).unwrap_or(&0) as f32 / 255.0;
                }
                // Lab lookup values are encoded over their ranges.
                if let ColorSpace::Lab { range, .. } = &**base {
                    comps[0] *= 100.0;
                    comps[1] = range[0] + comps[1] * (range[1] - range[0]);
                    comps[2] = range[2] + comps[2] * (range[3] - range[2]);
                }
                base.to_rgb(&comps[..n])
            }
            ColorSpace::Separation { alt, func, .. } | ColorSpace::DeviceN { alt, func, .. } => {
                let mut out = [0f32; 32];
                let n = alt.n().min(32);
                match func {
                    Some(f) => f.eval(c, &mut out[..n.max(f.outputs()).min(32)]),
                    None => {
                        // No function: treat tint as gray ink.
                        let v = 1.0 - g(0);
                        return [v, v, v];
                    }
                }
                alt.to_rgb(&out[..n])
            }
            ColorSpace::Pattern(_) => [0.0, 0.0, 0.0],
            ColorSpace::Icc { t, .. } => t.to_rgb(c),
        }
    }

    pub fn to_rgb8(&self, c: &[f32]) -> [u8; 3] {
        let v = self.to_rgb(c);
        [(v[0] * 255.0 + 0.5) as u8, (v[1] * 255.0 + 0.5) as u8, (v[2] * 255.0 + 0.5) as u8]
    }

    pub fn load(doc: &Document, o: &Object, res: Option<&Dict>) -> Option<Arc<ColorSpace>> {
        Self::load_depth(doc, o, res, 0)
    }

    /// A device colour space with `n` components as the page sees it: the
    /// resources' /DefaultGray, /DefaultRGB or /DefaultCMYK (ISO 32000-1
    /// §8.6.5.6), else for CMYK the document's output intent profile.
    pub fn device(doc: &Document, n: usize, res: Option<&Dict>, depth: u32) -> Arc<ColorSpace> {
        let key: &[u8] = match n {
            1 => b"DefaultGray",
            3 => b"DefaultRGB",
            _ => b"DefaultCMYK",
        };
        if depth < 4 {
            if let Some(r) = res {
                let csd = doc.dict_get(r, b"ColorSpace");
                if let Some(def) = csd.as_dict().and_then(|d| d.get(key)).cloned() {
                    // A default space must not name a device space again.
                    if !doc.resolve(&def).is_name(b"DeviceCMYK") {
                        if let Some(cs) = Self::load_depth(doc, &def, None, depth + 4) {
                            if cs.n() == n && !cs.is_pattern() {
                                return cs;
                            }
                        }
                    }
                }
            }
        }
        match n {
            1 => Arc::new(ColorSpace::Gray),
            3 => Arc::new(ColorSpace::Rgb),
            _ => match output_intent(doc) {
                Some(oi) if oi.cmyk.is_some() => Arc::new(ColorSpace::Icc { n: 4, t: oi.cmyk.clone().unwrap() }),
                _ => Arc::new(ColorSpace::Cmyk),
            },
        }
    }

    /// The process (CMYK) equivalent of a colour, 0..=1.
    pub fn cmyk_equiv(&self, c: &[f32]) -> [f32; 4] {
        let g = |i: usize| c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        match self {
            ColorSpace::Cmyk | ColorSpace::Icc { n: 4, .. } => [g(0), g(1), g(2), g(3)],
            ColorSpace::Gray => [0.0, 0.0, 0.0, 1.0 - g(0)],
            ColorSpace::Separation { alt, func: Some(f), .. } | ColorSpace::DeviceN { alt, func: Some(f), .. } => {
                let mut out = [0f32; 32];
                let n = alt.n().min(32);
                f.eval(c, &mut out[..n.max(f.outputs()).min(32)]);
                alt.cmyk_equiv(&out[..n])
            }
            other => {
                let v = other.to_rgb(c);
                rgb_to_cmyk(v)
            }
        }
    }

    fn load_depth(doc: &Document, o: &Object, res: Option<&Dict>, depth: u32) -> Option<Arc<ColorSpace>> {
        if depth > 8 {
            return None;
        }
        let o = doc.resolve(o);
        match &o {
            Object::Name(n) => match n.as_bytes() {
                b"DeviceGray" | b"G" | b"CalGray" => Some(Self::device(doc, 1, res, depth)),
                b"DeviceRGB" | b"RGB" | b"CalRGB" => Some(Self::device(doc, 3, res, depth)),
                b"DeviceCMYK" | b"CMYK" => Some(Self::device(doc, 4, res, depth)),
                b"Pattern" => Some(Arc::new(ColorSpace::Pattern(None))),
                b"Indexed" | b"I" => None,
                name => {
                    let r = res?;
                    let csd = doc.dict_get(r, b"ColorSpace");
                    let entry = csd.as_dict()?.get(name)?.clone();
                    Self::load_depth(doc, &entry, None, depth + 1)
                }
            },
            Object::Array(a) => {
                let fam = doc.resolve(a.first()?);
                let fam = fam.as_name()?;
                match fam {
                    b"CalGray" | b"CalRGB" => {
                        let d = a.get(1).map(|x| doc.resolve(x));
                        let d = d.as_ref().and_then(|x| x.as_dict());
                        let white = d.and_then(|d| doc.dict_get(d, b"WhitePoint").to_f32_array::<3>()).filter(|w| w.iter().all(|v| *v > 0.0)).unwrap_or([0.9505, 1.0, 1.089]);
                        if fam == b"CalGray" {
                            let g = d.and_then(|d| doc.dict_get_f32(d, b"Gamma")).unwrap_or(1.0);
                            // As good as what devices do.
                            if (2.0..2.6).contains(&g) {
                                return Some(Arc::new(ColorSpace::Gray));
                            }
                            return Some(Arc::new(ColorSpace::Icc { n: 1, t: IccTransform::calibrated_gray(g)? }));
                        }
                        let gamma = d.and_then(|d| doc.dict_get(d, b"Gamma").to_f32_array::<3>()).unwrap_or([1.0; 3]);
                        let m = d.and_then(|d| doc.dict_get(d, b"Matrix").to_f32_array::<9>()).unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
                        Some(Arc::new(ColorSpace::Icc { n: 3, t: IccTransform::calibrated_rgb(gamma, m, white)? }))
                    }
                    b"DeviceGray" | b"G" => Some(Self::device(doc, 1, res, depth)),
                    b"DeviceRGB" | b"RGB" => Some(Self::device(doc, 3, res, depth)),
                    b"DeviceCMYK" | b"CMYK" => Some(Self::device(doc, 4, res, depth)),
                    b"Lab" => {
                        let d = a.get(1).map(|x| doc.resolve(x));
                        let d = d.as_ref().and_then(|x| x.as_dict());
                        let wp = d.and_then(|d| doc.dict_get(d, b"WhitePoint").to_f32_array::<3>()).unwrap_or([0.9505, 1.0, 1.089]);
                        let range = d.and_then(|d| doc.dict_get(d, b"Range").to_f32_array::<4>()).unwrap_or([-100.0, 100.0, -100.0, 100.0]);
                        Some(Arc::new(ColorSpace::Lab { wp, range }))
                    }
                    b"ICCBased" => {
                        let sref = a.get(1)?.as_ref();
                        let s = doc.resolve(a.get(1)?);
                        let d = s.as_dict()?;
                        let n_decl = doc.dict_get_int(d, b"N").unwrap_or(0) as usize;
                        // Use the embedded profile when it parses.
                        let lookup = |doc: &Document| -> Option<Arc<IccTransform>> {
                            let caches = doc.caches();
                            if let Some(r) = sref {
                                if let Some(t) = caches.icc.lock().unwrap().get(&r) {
                                    return t.clone();
                                }
                            }
                            let t = s.as_stream().and_then(|st| doc.decode_stream(st).ok()).and_then(|data| IccTransform::from_bytes(&data));
                            if let Some(r) = sref {
                                caches.icc.lock().unwrap().insert(r, t.clone());
                            }
                            t
                        };
                        if let Some(t) = lookup(doc) {
                            if n_decl == 0 || t.n == n_decl {
                                return Some(Arc::new(ColorSpace::Icc { n: t.n, t }));
                            }
                        }
                        if let Some(alt) = d.get(b"Alternate") {
                            if let Some(cs) = Self::load_depth(doc, alt, res, depth + 1) {
                                if !cs.is_pattern() {
                                    return Some(cs);
                                }
                            }
                        }
                        match doc.dict_get_int(d, b"N").unwrap_or(3) {
                            1 => Some(Arc::new(ColorSpace::Gray)),
                            4 => Some(Arc::new(ColorSpace::Cmyk)),
                            _ => Some(Arc::new(ColorSpace::Rgb)),
                        }
                    }
                    b"Indexed" | b"I" => {
                        let base = Self::load_depth(doc, a.get(1)?, res, depth + 1)?;
                        let hival = doc.resolve(a.get(2)?).as_int()?.clamp(0, 255) as usize;
                        let lk = doc.resolve(a.get(3)?);
                        let lookup = match &lk {
                            Object::String(s) => s.to_vec(),
                            Object::Stream(s) => doc.decode_stream(s).ok()?,
                            _ => return None,
                        };
                        let need = (hival + 1) * base.n();
                        let mut lookup = lookup;
                        if lookup.len() < need {
                            lookup.resize(need, 0);
                        }
                        Some(Arc::new(ColorSpace::Indexed { base, hival, lookup: Arc::new(lookup) }))
                    }
                    b"Separation" => {
                        let name = doc.resolve(a.get(1)?);
                        let none = name.is_name(b"None");
                        let alt = Self::load_depth(doc, a.get(2)?, res, depth + 1).unwrap_or(Arc::new(ColorSpace::Gray));
                        if name.is_name(b"All") {
                            // Registration colour: tint applies to all inks; render as gray.
                            return Some(Arc::new(ColorSpace::Separation { alt: Arc::new(ColorSpace::Gray), func: Some(Arc::new(Function::Exponential { domain: (0.0, 1.0), c0: vec![1.0], c1: vec![0.0], n: 1.0, range: None })), none: false, colorant: Arc::from("All") }));
                        }
                        let func = a.get(3).and_then(|f| Function::load(doc, f));
                        let colorant: Arc<str> = Arc::from(name.as_name().map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_default().as_str());
                        Some(Arc::new(ColorSpace::Separation { alt, func, none, colorant }))
                    }
                    b"DeviceN" => {
                        let names = doc.resolve(a.get(1)?);
                        let names = names.as_array()?;
                        let n = names.len().clamp(1, 32);
                        let none = names.iter().all(|x| doc.resolve(x).is_name(b"None"));
                        let alt = Self::load_depth(doc, a.get(2)?, res, depth + 1).unwrap_or(Arc::new(ColorSpace::Gray));
                        let func = a.get(3).and_then(|f| Function::load(doc, f));
                        let colorants = Arc::new(names.iter().map(|x| doc.resolve(x).as_name().map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_default()).collect());
                        Some(Arc::new(ColorSpace::DeviceN { n, alt, func, none, colorants }))
                    }
                    b"Pattern" => {
                        let under = a.get(1).and_then(|u| Self::load_depth(doc, u, res, depth + 1));
                        Some(Arc::new(ColorSpace::Pattern(under)))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Builds a lookup table mapping 8-bit single-component samples to RGB
    /// (for Indexed / Separation images), applying decode ranges.
    pub fn table_1d(&self, decode: (f32, f32), maxv: u32) -> Vec<[u8; 3]> {
        let n = maxv as usize + 1;
        (0..n)
            .map(|i| {
                let v = decode.0 + (i as f32) * (decode.1 - decode.0) / maxv.max(1) as f32;
                self.to_rgb8(&[v])
            })
            .collect()
    }
}

/// Approximate press-CMYK (SWOP-like) to sRGB conversion: trilinear
/// interpolation between measured-style process colour corners for C, M, Y,
/// then darkening by K. Much closer to ICC-managed output than the naive
/// complement formula, without shipping ICC profiles.
const CMY_CORNERS: [[f32; 3]; 8] = [
    [255.0, 255.0, 255.0], // 000 paper
    [255.0, 242.0, 0.0],   // 001 Y
    [236.0, 0.0, 140.0],   // 010 M
    [237.0, 28.0, 36.0],   // 011 M+Y
    [0.0, 174.0, 239.0],   // 100 C
    [0.0, 166.0, 81.0],    // 101 C+Y
    [46.0, 49.0, 146.0],   // 110 C+M
    [44.0, 42.0, 44.0],    // 111 C+M+Y
];

#[inline]
fn cmyk_core(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    let (c, m, y, k) = (c.clamp(0.0, 1.0), m.clamp(0.0, 1.0), y.clamp(0.0, 1.0), k.clamp(0.0, 1.0));
    let mut out = [0f32; 3];
    let w = [
        (1.0 - c) * (1.0 - m) * (1.0 - y),
        (1.0 - c) * (1.0 - m) * y,
        (1.0 - c) * m * (1.0 - y),
        (1.0 - c) * m * y,
        c * (1.0 - m) * (1.0 - y),
        c * (1.0 - m) * y,
        c * m * (1.0 - y),
        c * m * y,
    ];
    for i in 0..8 {
        for ch in 0..3 {
            out[ch] += w[i] * CMY_CORNERS[i][ch];
        }
    }
    let kf = 1.0 - 0.86 * k;
    [out[0] * kf / 255.0, out[1] * kf / 255.0, out[2] * kf / 255.0]
}

#[inline]
pub fn cmyk_to_rgb(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    match default_cmyk() {
        Some(t) => t.to_rgb(&[c, m, y, k]),
        None => cmyk_core(c, m, y, k),
    }
}

#[inline]
pub fn cmyk8_to_rgb8(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    if let Some(t) = default_cmyk() {
        return t.to_rgb8(&[c, m, y, k]);
    }
    let v = cmyk_core(c as f32 / 255.0, m as f32 / 255.0, y as f32 / 255.0, k as f32 / 255.0);
    [(v[0] * 255.0 + 0.5) as u8, (v[1] * 255.0 + 0.5) as u8, (v[2] * 255.0 + 0.5) as u8]
}

fn lab_to_rgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let g = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { 108.0 / 841.0 * (t - 4.0 / 29.0) };
    // Relative to the white point, which is the paper: taken as D50, the one
    // of the profile connection space, then to linear sRGB.
    let x = 0.9642 * g(fx);
    let y = g(fy);
    let z = 0.8249 * g(fz);
    let r = 3.1339 * x - 1.6169 * y - 0.4906 * z;
    let gg = -0.9788 * x + 1.9161 * y + 0.0335 * z;
    let bb = 0.0719 * x - 0.2290 * y + 1.4052 * z;
    let gamma = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    [gamma(r), gamma(gg), gamma(bb)]
}

/// Naive RGB to CMYK (full black generation), 0..=1.
pub fn rgb_to_cmyk(v: [f32; 3]) -> [f32; 4] {
    let k = 1.0 - v[0].max(v[1]).max(v[2]);
    if k >= 1.0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let d = 1.0 - k;
    [(1.0 - v[0] - k) / d, (1.0 - v[1] - k) / d, (1.0 - v[2] - k) / d, k]
}

/// A document's output intent (ISO 32000-1 §14.11.5).
#[derive(Debug)]
pub struct OutputIntent {
    /// /S: GTS_PDFX, GTS_PDFA1, ISO_PDFE1, …
    pub subtype: String,
    /// The destination profile, when it is a usable CMYK profile.
    pub cmyk: Option<Arc<IccTransform>>,
}

/// The first output intent of the catalog with a destination profile.
pub fn output_intent(doc: &Document) -> Option<&OutputIntent> {
    doc.caches()
        .output_intent
        .get_or_init(|| {
            let cat = doc.catalog();
            let arr = doc.dict_get(&cat, b"OutputIntents");
            let list = arr.as_array()?;
            let mut first = None;
            for oi in list.iter().map(|o| doc.resolve(o)) {
                let Some(d) = oi.as_dict() else { continue };
                let subtype = d.get_name(b"S").map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_default();
                let prof = doc.dict_get(d, b"DestOutputProfile");
                let t = prof.as_stream().and_then(|s| doc.decode_stream(s).ok()).and_then(|b| IccTransform::from_bytes(&b));
                let cmyk = t.filter(|t| t.n == 4);
                let it = OutputIntent { subtype, cmyk };
                if it.cmyk.is_some() {
                    return Some(it);
                }
                first.get_or_insert(it);
            }
            first
        })
        .as_ref()
}

/// CMYK inks to RGB for a document: through its output intent profile,
/// else the default conversion.
pub fn doc_cmyk_conv(doc: &Document) -> Arc<super::device::CmykConv> {
    match output_intent(doc).and_then(|o| o.cmyk.clone()) {
        Some(t) => Arc::new(move |c: [u8; 4]| t.to_rgb8(&c)),
        None => Arc::new(|c: [u8; 4]| cmyk8_to_rgb8(c[0], c[1], c[2], c[3])),
    }
}
