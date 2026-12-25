//! PDF fonts (ISO 32000-1 §9.5–9.10): simple fonts (Type 1, TrueType,
//! Type 3), composite fonts (Type 0 / CID), encodings, widths, ToUnicode and
//! font substitution.

use super::device::{GlyphPos, TextRun};
use super::fontsub;
use crate::font::cff::CffFont;
use crate::font::cmap::{load_system_cmap, CMap};
use crate::font::data::FontData;
use crate::font::encodings;
use crate::font::glyph_order::Order;
use crate::font::glyphlist;
use crate::font::outline::OutlineSink;
use crate::font::sfnt::SfntFont;
use crate::font::type1::Type1Font;
use crate::geom::{Matrix, Rect};
use crate::pdf::document::Document;
use crate::pdf::object::{Dict, ObjRef, Object};
use crate::raster::path::Path;
use crate::util::letters::Letters;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Font programs

pub struct Type1Program {
    pub font: Type1Font,
}

pub enum FontProgram {
    Sfnt(SfntFont),
    /// OpenType with CFF outlines.
    OpenTypeCff(SfntFont, CffFont),
    Cff(CffFont),
    Type1(Type1Program),
}

impl std::fmt::Debug for FontProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FontProgram::Sfnt(_) => write!(f, "TrueType"),
            FontProgram::OpenTypeCff(..) => write!(f, "OpenType-CFF"),
            FontProgram::Cff(_) => write!(f, "CFF"),
            FontProgram::Type1(_) => write!(f, "Type1"),
        }
    }
}

impl FontProgram {
    fn from_sfnt(data: FontData) -> Option<FontProgram> {
        Self::from_sfnt_index(data, 0)
    }

    /// One face of an sfnt file (a TrueType/OpenType collection has several).
    pub fn from_sfnt_index(data: FontData, index: u32) -> Option<FontProgram> {
        Self::of_sfnt(SfntFont::parse(data, index).ok()?)
    }

    /// The program of an sfnt font, with its outlines of either kind.
    pub fn of_sfnt(s: SfntFont) -> Option<FontProgram> {
        if !s.has_glyf() {
            if let Some(cff) = s.cff_data() {
                let c = CffFont::parse(cff).ok()?;
                return Some(FontProgram::OpenTypeCff(s, c));
            }
        }
        Some(FontProgram::Sfnt(s))
    }

    fn from_type1(data: &[u8]) -> Option<FontProgram> {
        let font = Type1Font::parse(data).ok()?;
        Some(FontProgram::Type1(Type1Program { font }))
    }

    /// The family name of an sfnt font.
    pub fn family_name(&self) -> Option<String> {
        match self {
            FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _) => s.family_name(),
            _ => None,
        }
    }

    /// Detects the format of a font file.
    pub fn from_file_bytes(data: impl Into<FontData>) -> Option<FontProgram> {
        let data = data.into();
        if data.len() < 4 {
            return None;
        }
        let magic = &data[..4];
        if magic == b"\0\x01\0\0" || magic == b"true" || magic == b"OTTO" || magic == b"ttcf" || magic == b"typ1" {
            return FontProgram::from_sfnt(data);
        }
        if data[0] == 1 && data[1] == 0 && data[2] >= 4 {
            return CffFont::parse(data).ok().map(FontProgram::Cff);
        }
        FontProgram::from_type1(&data)
    }

    /// A variable font at one place on its axes.
    pub fn from_fixed(f: crate::font::vary::Fixed) -> Option<FontProgram> {
        let mut p = FontProgram::from_file_bytes(f.data)?;
        if let FontProgram::Sfnt(s) = &mut p {
            s.regions = f.regions;
        }
        Some(p)
    }

    /// Glyph units -> em.
    pub fn matrix(&self) -> Matrix {
        match self {
            FontProgram::Sfnt(s) => {
                let u = 1.0 / s.units_per_em().max(1) as f32;
                Matrix::scale(u, u)
            }
            FontProgram::OpenTypeCff(_, c) | FontProgram::Cff(c) => Matrix::from_array(c.font_matrix()),
            FontProgram::Type1(t) => Matrix::from_array(t.font.font_matrix()),
        }
    }

    pub fn glyph_outline(&self, gid: u32, sink: &mut dyn OutlineSink) -> bool {
        match self {
            FontProgram::Sfnt(s) => gid <= u16::MAX as u32 && s.glyph_outline(gid as u16, sink),
            FontProgram::OpenTypeCff(_, c) | FontProgram::Cff(c) => gid <= u16::MAX as u32 && c.glyph_outline(gid as u16, sink),
            FontProgram::Type1(t) => match t.font.glyph_name(gid) {
                Some(n) => t.font.glyph_outline(n, sink),
                None => false,
            },
        }
    }

    /// Advance width in glyph units.
    pub fn advance(&self, gid: u32) -> Option<f32> {
        match self {
            FontProgram::Sfnt(s) => s.advance_width(gid.min(65535) as u16).map(|v| v as f32),
            FontProgram::OpenTypeCff(s, c) => s.advance_width(gid.min(65535) as u16).map(|v| v as f32).or_else(|| c.advance_width(gid.min(65535) as u16)),
            FontProgram::Cff(c) => c.advance_width(gid.min(65535) as u16),
            FontProgram::Type1(t) => t.font.advance_width_of(gid),
        }
    }

    pub fn gid_for_name(&self, name: &str) -> Option<u32> {
        match self {
            FontProgram::Sfnt(s) => s.glyph_by_name(name).map(|g| g as u32),
            FontProgram::OpenTypeCff(s, c) => c.gid_for_name(name).or_else(|| s.glyph_by_name(name)).map(|g| g as u32),
            FontProgram::Cff(c) => c.gid_for_name(name).map(|g| g as u32),
            FontProgram::Type1(t) => t.font.glyph_index(name),
        }
    }

    pub fn lookup_unicode(&self, c: u32) -> Option<u32> {
        match self {
            FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _) => s.lookup_unicode(c).map(|g| g as u32),
            _ => {
                let ch = char::from_u32(c)?;
                let n = glyphlist::unicode_to_name(ch)?;
                self.gid_for_name(n).or_else(|| self.gid_for_name(&format!("uni{:04X}", c)))
            }
        }
    }

    /// What a character is shown with that the font lacks: its glyph for
    /// that, which is the first only in fonts where glyphs have numbers.
    fn missing(&self) -> u32 {
        match self {
            FontProgram::Type1(_) => self.gid_for_name(".notdef").unwrap_or(NOTHING),
            _ => 0,
        }
    }

    /// Built-in encoding: code -> gid.
    fn builtin(&self) -> Option<[Option<u32>; 256]> {
        match self {
            FontProgram::Cff(c) | FontProgram::OpenTypeCff(_, c) => {
                let e = c.encoding();
                Some(std::array::from_fn(|i| e[i].map(|g| g as u32)))
            }
            FontProgram::Type1(t) => {
                let e = t.font.encoding();
                Some(std::array::from_fn(|i| e[i].as_ref().and_then(|n| t.font.glyph_index(n))))
            }
            FontProgram::Sfnt(_) => None,
        }
    }

    fn builtin_names(&self) -> Option<Vec<Option<String>>> {
        match self {
            FontProgram::Type1(t) => Some(t.font.encoding().to_vec()),
            FontProgram::Cff(c) | FontProgram::OpenTypeCff(_, c) => {
                let e = c.encoding();
                Some(e.iter().map(|g| g.and_then(|g| c.glyph_name(g).map(|s| s.to_string()))).collect())
            }
            _ => None,
        }
    }

    fn is_cid_cff(&self) -> Option<&CffFont> {
        match self {
            FontProgram::Cff(c) | FontProgram::OpenTypeCff(_, c) if c.is_cid() => Some(c),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// PDF fonts

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontKind {
    Type1,
    TrueType,
    Type3,
    Type0,
}

pub struct Type3Font {
    pub char_procs: Arc<Dict>,
    pub resources: Option<Arc<Dict>>,
    pub matrix: Matrix,
    pub names: Vec<Option<String>>,
    /// The programs of the glyphs read so far.
    procs: Mutex<HashMap<u32, Option<Arc<GlyphProc>>>>,
}

/// The program of a Type 3 glyph.
pub struct GlyphProc {
    pub id: Option<ObjRef>,
    pub content: Vec<u8>,
    /// It may show text of its own.
    pub shows_text: bool,
    /// The box it says to be in, where it only fills shapes (with one
    /// colour, that of the text) and those are all there is to it.
    pub shape: Option<Rect>,
}

impl Type3Font {
    pub fn glyph(&self, doc: &Document, code: u32) -> Option<Arc<GlyphProc>> {
        if let Some(p) = self.procs.lock().unwrap().get(&code) {
            return p.clone();
        }
        let read = || {
            let o = self.char_procs.get(self.names.get(code as usize)?.as_ref()?.as_bytes())?;
            let content = doc.decode_stream(doc.resolve(o).as_stream()?).ok()?;
            let has = |w: &[u8]| content.windows(w.len()).any(|c| c == w);
            let shape = only_fills(&content);
            let shows_text = shape.is_none() && (has(b"Tj") || has(b"TJ") || has(b"Do") || has(b"'") || has(b"\""));
            Some(Arc::new(GlyphProc { id: o.as_ref(), shows_text, shape, content }))
        };
        let p = read();
        self.procs.lock().unwrap().insert(code, p.clone());
        p
    }
}

/// The box that `d1` gives, of a glyph program that only fills paths and
/// stencils in the colour it is shown in.
fn only_fills(content: &[u8]) -> Option<Rect> {
    let words = |c: &[u8]| -> Vec<Vec<u8>> { c.split(|b| b.is_ascii_whitespace() || matches!(b, b'[' | b']' | 0)).filter(|w| !w.is_empty()).map(|w| w.to_vec()).collect() };
    let place = |w: &[u8]| content.windows(w.len() + 1).position(|c| c[..w.len()] == *w && c[w.len()].is_ascii_whitespace());
    let end = place(b"d1")?;
    let v: Vec<f32> = words(&content[..end]).iter().map(|w| std::str::from_utf8(w).ok()?.parse().ok()).collect::<Option<_>>()?;
    let rest = &content[end + 2..];
    let find = |w: &[u8; 4]| rest.windows(4).position(|c| c[0].is_ascii_whitespace() && c[1..3] == w[1..3] && (c[3].is_ascii_whitespace() || c[3] == b'/'));
    let (before, after) = match find(b" BI ") {
        Some(b) => {
            let e = rest.windows(3).rposition(|c| c[0].is_ascii_whitespace() && c[1..] == *b"EI").filter(|e| *e > b)?;
            let id = rest[b..e].windows(3).position(|c| c == b"ID " || c == b"ID\n" || c == b"ID\r")?;
            let d = &rest[b..b + id];
            let mask = d.windows(3).any(|c| c == b"/IM") || d.windows(10).any(|c| c == b"/ImageMask");
            (&rest[..b], if mask { &rest[e + 3..] } else { return None })
        }
        None => (rest, &rest[..0]),
    };
    let known = |w: &Vec<u8>| {
        matches!(&w[..], b"q" | b"Q" | b"cm" | b"w" | b"J" | b"j" | b"M" | b"d" | b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"f" | b"F" | b"f*" | b"n" | b"W" | b"W*" | b"i") || std::str::from_utf8(w).is_ok_and(|w| w.parse::<f32>().is_ok())
    };
    if v.len() != 6 || !words(before).iter().chain(&words(after)).all(known) {
        return None;
    }
    let said = Rect::from_corners(v[2], v[3], v[4], v[5]);
    // Without a change of coordinates or a picture, the box of the paths.
    let own = (after.is_empty() && !words(before).iter().any(|w| w == b"cm")).then(|| path_box(&words(before))).flatten();
    let r = own.unwrap_or(said);
    (r.width() > 0.0 && r.height() > 0.0 && r.width().is_finite() && r.height().is_finite()).then_some(r)
}

/// The box of the points of the paths that operators make of their numbers.
fn path_box(words: &[Vec<u8>]) -> Option<Rect> {
    let (mut r, mut nums) = (Rect::new(f32::MAX, f32::MAX, f32::MIN, f32::MIN), Vec::new());
    for w in words {
        if let Some(v) = std::str::from_utf8(w).ok().and_then(|w| w.parse::<f32>().ok()) {
            nums.push(v);
            continue;
        }
        let points: &[f32] = match (&w[..], nums.len()) {
            (b"m" | b"l", 2) | (b"c", 6) | (b"v" | b"y", 4) => &nums,
            (b"re", 4) => &[nums[0], nums[1], nums[0] + nums[2], nums[1] + nums[3]],
            (b"m" | b"l" | b"c" | b"v" | b"y" | b"re", _) => return None,
            _ => &[],
        };
        points.chunks_exact(2).for_each(|p| r.include_point(p[0], p[1]));
        nums.clear();
    }
    (!r.is_empty()).then_some(r)
}

struct CidWidths {
    dw: f32,
    ranges: Vec<(u32, u32, WidthSpec)>,
    dw2: (f32, f32),
    vranges: Vec<(u32, u32, VSpec)>,
}

enum WidthSpec {
    Const(f32),
    List(Vec<f32>),
}

enum VSpec {
    Const(f32, f32, f32),
    List(Vec<(f32, f32, f32)>),
}

struct CidInfo {
    cmap: Arc<CMap>,
    cid_to_gid: Option<Vec<u16>>,
    widths: CidWidths,
    /// Substituted (non-embedded) CID font: map via Unicode.
    via_unicode: bool,
    /// CID to Unicode of the font's character collection (text without a
    /// ToUnicode map, and substituted fonts).
    cid_unicode: Option<Arc<Vec<u32>>>,
    /// A font that is not there and has no collection: its CIDs are glyphs
    /// of the real font.
    order: Option<Order>,
    /// Codes are said to be Unicode (a /ToUnicode of /Identity-H).
    is_unicode: bool,
}

/// Glyphs from here on are of the [`PdfFont::fallback`].
pub const FALLBACK: u32 = 1 << 24;
/// No glyph at all.
const NOTHING: u32 = u32::MAX;

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

pub struct PdfFont {
    pub id: usize,
    pub name: String,
    pub kind: FontKind,
    pub program: Option<Arc<FontProgram>>,
    /// For the characters that a substitute lacks.
    fallback: Option<Arc<FontProgram>>,
    /// It as a font of its own.
    spare: OnceLock<Arc<PdfFont>>,
    pub embedded: bool,
    /// Glyph units -> em.
    pub matrix: Matrix,
    pub wmode: u8,
    pub flags: u32,
    code_to_gid: Vec<u32>,
    widths: Vec<f32>,
    /// How wide what `widths` does not say is, and whether it is so even
    /// when the glyph has a width of its own.
    missing_width: (bool, f32),
    names: Vec<Option<String>>,
    /// What the codes of one byte stand for, as far as it was asked for.
    said: OnceLock<Box<[OnceLock<Option<Letters>>]>>,
    cid: Option<CidInfo>,
    to_unicode: Option<Arc<CMap>>,
    pub type3: Option<Type3Font>,
    outlines: Mutex<crate::util::FxHashMap<u32, Option<Arc<Path>>>>,
    /// How wide the glyphs of codes are in the font itself, as far as it was
    /// asked for (fonts of one byte).
    own_widths: Box<[OnceLock<Option<f32>>]>,
    /// What glyphs stand for that are more than one character.
    clusters: Mutex<Vec<Arc<str>>>,
}

/// Codes from here on are of [`PdfFont::cluster`].
const CLUSTERS: u32 = 0x11_0000;

impl std::fmt::Debug for PdfFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PdfFont({} {:?} {:?} embedded={})", self.name, self.kind, self.program, self.embedded)
    }
}

fn name_of(doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
    doc.dict_get(d, key).as_name().map(|n| String::from_utf8_lossy(n).into_owned())
}

fn load_embedded(doc: &Document, fd: Option<&Dict>) -> Option<FontProgram> {
    let fd = fd?;
    for key in [&b"FontFile2"[..], b"FontFile3", b"FontFile"] {
        let o = doc.dict_get(fd, key);
        let Some(s) = o.as_stream() else { continue };
        let Ok(data) = doc.decode_stream(s) else { continue };
        if data.len() < 4 {
            continue;
        }
        let data = FontData::from(data);
        let sub = doc.dict_get(&s.dict, b"Subtype");
        let p = match (key, sub.as_name()) {
            (b"FontFile3", Some(b"Type1C")) | (b"FontFile3", Some(b"CIDFontType0C")) => {
                CffFont::parse(data.clone()).ok().map(FontProgram::Cff).or_else(|| FontProgram::from_file_bytes(data))
            }
            _ => FontProgram::from_file_bytes(data),
        };
        if p.is_some() {
            return p;
        }
    }
    None
}

fn reverse_mac_roman(name: &str) -> Option<u32> {
    encodings::MAC_ROMAN.iter().position(|n| *n == Some(name)).map(|i| i as u32)
}

impl PdfFont {
    /// A font program used by itself, its glyphs given by index, for
    /// documents other than PDF.
    pub fn from_program(program: Option<Arc<FontProgram>>) -> PdfFont {
        PdfFont {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name: program.as_ref().and_then(|p| p.family_name()).unwrap_or_default(),
            kind: FontKind::TrueType,
            matrix: program.as_ref().map_or(Matrix::scale(0.001, 0.001), |p| p.matrix()),
            program,
            fallback: None,
            spare: Default::default(),
            embedded: false,
            wmode: 0,
            flags: 0,
            code_to_gid: Vec::new(),
            widths: Vec::new(),
            names: Vec::new(),
            cid: None,
            to_unicode: None,
            type3: None,
            outlines: Mutex::default(),
            missing_width: (false, 0.0),
            own_widths: Box::default(),
            clusters: Mutex::default(),
            said: OnceLock::new(),
        }
    }

    /// A code for a glyph that stands for several characters.
    pub fn cluster(&self, text: &str) -> u32 {
        let mut c = text.chars();
        if let (Some(a), None) = (c.next(), c.next()) {
            return a as u32;
        }
        let mut l = self.clusters.lock().unwrap();
        let i = l.iter().position(|t| **t == *text).unwrap_or_else(|| {
            l.push(text.into());
            l.len() - 1
        });
        CLUSTERS + i as u32
    }

    /// The characters of such a code.
    pub fn cluster_text(&self, code: u32) -> Option<Arc<str>> {
        self.clusters.lock().unwrap().get(code.checked_sub(CLUSTERS)? as usize).cloned()
    }

    pub fn load(doc: &Document, font_obj: &Object) -> Option<Arc<PdfFont>> {
        let o = doc.resolve(font_obj);
        let d = o.as_dict()?;
        let subtype = doc.dict_get(d, b"Subtype");
        let f = match subtype.as_name() {
            Some(b"Type0") => Self::load_type0(doc, d),
            Some(b"Type3") => Self::load_type3(doc, d),
            Some(b"TrueType") => Self::load_simple(doc, d, FontKind::TrueType),
            _ => Self::load_simple(doc, d, FontKind::Type1),
        };
        f.map(Arc::new)
    }

    fn descriptor(doc: &Document, d: &Dict) -> Option<Arc<Dict>> {
        doc.dict_get(d, b"FontDescriptor").as_dict_arc()
    }

    fn load_simple(doc: &Document, d: &Dict, mut kind: FontKind) -> Option<PdfFont> {
        let base = name_of(doc, d, b"BaseFont").unwrap_or_default();
        let fd = Self::descriptor(doc, d);
        let flags = fd.as_ref().and_then(|f| doc.dict_get_int(f, b"Flags")).unwrap_or(0) as u32;
        let embedded_prog = load_embedded(doc, fd.as_deref());
        let embedded = embedded_prog.is_some();
        let program: Option<Arc<FontProgram>> = match embedded_prog {
            Some(p) => Some(Arc::new(p)),
            None => {
                let weight = fd.as_ref().and_then(|f| doc.dict_get_f32(f, b"FontWeight"));
                let ia = fd.as_ref().and_then(|f| doc.dict_get_f32(f, b"ItalicAngle")).unwrap_or(0.0);
                fontsub::load(fontsub::classify(&base, flags, weight, ia))
            }
        };
        if let Some(FontProgram::Sfnt(_)) = program.as_deref() {
            if embedded {
                kind = FontKind::TrueType;
            }
        }
        let fallback = if embedded { None } else { fontsub::load_unicode_fallback() };
        let stripped = match base.find('+') {
            Some(6) => base[7..].to_string(),
            _ => base.clone(),
        };
        let symbolic_name = {
            let l = stripped.to_ascii_lowercase();
            if l.starts_with("symbol") {
                Some(&encodings::SYMBOL)
            } else if l.contains("dingbats") {
                Some(&encodings::ZAPF_DINGBATS)
            } else {
                None
            }
        };
        // Encoding names.
        let enc = doc.dict_get(d, b"Encoding");
        let mut names: Vec<Option<String>> = vec![None; 256];
        let mut have_base = false;
        let base_table = |n: &[u8]| encodings::by_name(n);
        let set_table = |names: &mut Vec<Option<String>>, t: &[Option<&str>; 256]| {
            for i in 0..256 {
                names[i] = t[i].map(|s| s.to_string());
            }
        };
        let mut differences: Option<Object> = None;
        match &enc {
            Object::Name(n) => {
                if let Some(t) = base_table(n.as_bytes()) {
                    set_table(&mut names, t);
                    have_base = true;
                }
            }
            Object::Dict(ed) => {
                if let Some(bn) = doc.dict_get(ed, b"BaseEncoding").as_name() {
                    if let Some(t) = base_table(bn) {
                        set_table(&mut names, t);
                        have_base = true;
                    }
                }
                differences = Some(doc.dict_get(ed, b"Differences"));
            }
            _ => {}
        }
        let symbolic = flags & 4 != 0 && flags & 32 == 0;
        if !have_base {
            let builtin_names = if embedded { program.as_ref().and_then(|p| p.builtin_names()) } else { None };
            if let (false, Some(t)) = (embedded, symbolic_name) {
                set_table(&mut names, t);
            } else if let Some(bn) = builtin_names {
                for i in 0..256 {
                    names[i] = bn.get(i).cloned().flatten();
                }
            } else if !(kind == FontKind::TrueType && symbolic && embedded) {
                set_table(&mut names, &encodings::STANDARD);
            }
        }
        let mut has_differences = false;
        if let Some(diff) = differences {
            if let Some(a) = diff.as_array() {
                let mut code = 0i64;
                for item in a {
                    match doc.resolve(item) {
                        Object::Int(c) => code = c,
                        Object::Real(c) => code = c as i64,
                        Object::Name(n) => {
                            if (0..256).contains(&code) {
                                names[code as usize] = Some(String::from_utf8_lossy(n.as_bytes()).into_owned());
                                has_differences = true;
                            }
                            code += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        // code -> gid
        let mut code_to_gid = vec![0u32; 256];
        if let Some(p) = program.as_deref() {
            let builtin = if embedded { p.builtin() } else { None };
            match p {
                FontProgram::Sfnt(s) => {
                    let subs = s.cmap_subtables();
                    let has31 = subs.contains(&(3, 1)) || subs.contains(&(3, 10)) || subs.iter().any(|&(pl, _)| pl == 0);
                    let has30 = subs.contains(&(3, 0));
                    let has10 = subs.contains(&(1, 0));
                    let use_names = !symbolic || have_base || has_differences || !embedded;
                    for code in 0..256u32 {
                        let name = names[code as usize].as_deref();
                        let mut gid = None;
                        if use_names && has31 {
                            if let Some(n) = name {
                                if let Some(u) = glyphlist::name_to_unicode(n) {
                                    let cp = u.chars().next().map(|c| c as u32).unwrap_or(0);
                                    gid = s.lookup_unicode(cp).filter(|g| *g != 0).map(|g| g as u32);
                                }
                                if gid.is_none() {
                                    gid = s.glyph_by_name(n).map(|g| g as u32);
                                }
                            }
                        }
                        if gid.is_none() && has30 {
                            for base in [0u32, 0xF000, 0xF100, 0xF200] {
                                if let Some(g) = s.cmap_lookup(3, 0, base + code).filter(|g| *g != 0) {
                                    gid = Some(g as u32);
                                    break;
                                }
                            }
                        }
                        if gid.is_none() && has10 {
                            let mc = name.and_then(reverse_mac_roman).unwrap_or(code);
                            gid = s.cmap_lookup(1, 0, mc).filter(|g| *g != 0).map(|g| g as u32);
                        }
                        if gid.is_none() && has31 && !use_names {
                            gid = s.lookup_unicode(code).filter(|g| *g != 0).map(|g| g as u32);
                        }
                        if gid.is_none() {
                            if let Some(n) = name {
                                gid = s.glyph_by_name(n).map(|g| g as u32);
                            }
                        }
                        if gid.is_none() && !has31 && !has30 && !has10 && embedded {
                            gid = Some(code);
                        }
                        code_to_gid[code as usize] = gid.unwrap_or(0);
                    }
                }
                _ => {
                    for code in 0..256usize {
                        let mut gid = names[code].as_deref().and_then(|n| p.gid_for_name(n));
                        if gid.is_none() && !embedded {
                            // Substitute: try via Unicode (e.g. uniXXXX names).
                            if let Some(u) = names[code].as_deref().and_then(glyphlist::name_to_unicode) {
                                if let Some(c) = u.chars().next() {
                                    gid = p.lookup_unicode(c as u32);
                                }
                            }
                        }
                        if gid.is_none() {
                            if let Some(b) = &builtin {
                                gid = b[code];
                            }
                        }
                        if let (None, false, Some(u)) = (gid, embedded, names[code].as_deref().and_then(glyphlist::name_to_unicode)) {
                            gid = u.chars().next().and_then(|c| from_fallback(&fallback, c));
                        }
                        code_to_gid[code] = gid.unwrap_or_else(|| p.missing());
                    }
                }
            }
        }
        // Widths (1/1000 em).
        let mut widths = vec![f32::NAN; 256]; // "not a number": not said
        let first = doc.dict_get_int(d, b"FirstChar").unwrap_or(0).clamp(0, 255) as usize;
        let missing = fd.as_ref().and_then(|f| doc.dict_get_f32(f, b"MissingWidth")).unwrap_or(f32::NAN);
        if let Some(w) = doc.dict_get(d, b"Widths").as_array() {
            for (i, v) in w.iter().enumerate() {
                if first + i < 256 {
                    widths[first + i] = doc.resolve(v).as_f32().unwrap_or(0.0);
                }
            }
        }
        let has_widths = doc.dict_get(d, b"Widths").as_array().is_some_and(|w| !w.is_empty());
        let pm = program.as_ref().map(|p| p.matrix()).unwrap_or(Matrix::scale(0.001, 0.001));
        let to_unicode = load_to_unicode(doc, d);
        Some(PdfFont {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name: stripped,
            kind,
            matrix: pm,
            program,
            fallback,
            spare: Default::default(),
            embedded,
            wmode: 0,
            flags,
            code_to_gid,
            widths,
            names,
            cid: None,
            to_unicode,
            type3: None,
            outlines: Mutex::new(Default::default()),
            missing_width: (fd.is_some() && has_widths, if missing.is_nan() { 0.0 } else { missing }),
            own_widths: (0..256).map(|_| OnceLock::new()).collect(),
            clusters: Mutex::default(),
            said: OnceLock::new(),
        })
    }

    fn load_type3(doc: &Document, d: &Dict) -> Option<PdfFont> {
        let matrix = doc.dict_get(d, b"FontMatrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or(Matrix::scale(0.001, 0.001));
        let char_procs = doc.dict_get(d, b"CharProcs").as_dict_arc().unwrap_or_default();
        let resources = doc.dict_get(d, b"Resources").as_dict_arc();
        let mut names: Vec<Option<String>> = vec![None; 256];
        let enc = doc.dict_get(d, b"Encoding");
        if let Some(ed) = enc.as_dict() {
            if let Some(a) = doc.dict_get(ed, b"Differences").as_array() {
                let mut code = 0i64;
                for item in a {
                    match doc.resolve(item) {
                        Object::Int(c) => code = c,
                        Object::Name(n) => {
                            if (0..256).contains(&code) {
                                names[code as usize] = Some(String::from_utf8_lossy(n.as_bytes()).into_owned());
                            }
                            code += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut widths = vec![0f32; 256];
        let first = doc.dict_get_int(d, b"FirstChar").unwrap_or(0).clamp(0, 255) as usize;
        if let Some(w) = doc.dict_get(d, b"Widths").as_array() {
            for (i, v) in w.iter().enumerate() {
                if first + i < 256 {
                    // Type 3 widths are in glyph space; convert to 1/1000 em.
                    widths[first + i] = doc.resolve(v).as_f32().unwrap_or(0.0) * matrix.a * 1000.0;
                }
            }
        }
        let to_unicode = load_to_unicode(doc, d);
        Some(PdfFont {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name: name_of(doc, d, b"Name").unwrap_or_else(|| "Type3".into()),
            kind: FontKind::Type3,
            program: None,
            fallback: None,
            spare: Default::default(),
            embedded: true,
            matrix,
            wmode: 0,
            flags: 0,
            code_to_gid: (0..256).collect(),
            widths,
            names: names.clone(),
            cid: None,
            to_unicode,
            type3: Some(Type3Font { char_procs, resources, matrix, names, procs: Mutex::default() }),
            outlines: Mutex::new(Default::default()),
            missing_width: (false, 0.0),
            own_widths: Box::default(),
            clusters: Mutex::default(),
            said: OnceLock::new(),
        })
    }

    fn load_type0(doc: &Document, d: &Dict) -> Option<PdfFont> {
        let base = name_of(doc, d, b"BaseFont").unwrap_or_default();
        let enc = doc.dict_get(d, b"Encoding");
        let cmap: Arc<CMap> = match &enc {
            Object::Name(n) => match n.as_bytes() {
                b"Identity-H" => Arc::new(CMap::identity(true, false)),
                b"Identity-V" => Arc::new(CMap::identity(true, true)),
                other => load_system_cmap(&String::from_utf8_lossy(other)).unwrap_or_else(|| Arc::new(CMap::identity(true, other.ends_with(b"-V")))),
            },
            Object::Stream(s) => {
                let data = doc.decode_stream(s).unwrap_or_default();
                match CMap::parse(&data, &|n| load_system_cmap(n)) {
                    Ok(c) => Arc::new(c),
                    Err(_) => Arc::new(CMap::identity(true, false)),
                }
            }
            _ => Arc::new(CMap::identity(true, false)),
        };
        let wmode = cmap.wmode();
        let desc = doc.dict_get(d, b"DescendantFonts");
        let df = desc.as_array().and_then(|a| a.first()).map(|o| doc.resolve(o)).or_else(|| Some(desc.clone()))?;
        let df = df.as_dict()?.clone();
        let fd = Self::descriptor(doc, &df);
        let flags = fd.as_ref().and_then(|f| doc.dict_get_int(f, b"Flags")).unwrap_or(0) as u32;
        let embedded_prog = load_embedded(doc, fd.as_deref());
        let embedded = embedded_prog.is_some();
        // The character collection (Adobe-Japan1, …).
        let csi = doc.dict_get(&df, b"CIDSystemInfo");
        let csi_str = |k: &[u8]| csi.as_dict().and_then(|c| doc.dict_get(c, k).as_string().map(|b| String::from_utf8_lossy(b).to_string())).unwrap_or_default();
        let (registry, ordering) = (csi_str(b"Registry"), csi_str(b"Ordering"));
        let cid_unicode = if !registry.is_empty() && !ordering.is_empty() && ordering != "Identity" { crate::font::cmap::cid_to_unicode(&format!("{registry}-{ordering}")) } else { None };
        let mut order = None;
        let (program, fallback, via_unicode) = match embedded_prog {
            Some(p) => (Some(Arc::new(p)), None, false),
            None => {
                // CJK collections get a system CJK font; others a broad
                // Unicode font.
                let cjk = fontsub::Cjk::from_ordering(&ordering).or_else(|| fontsub::Cjk::from_ordering(cmap.name()));
                let lower = base.to_ascii_lowercase();
                let serif_name = ["mincho", "song", "ming", "batang", "serif", "myeongjo", "kai"].iter().any(|k| lower.contains(k));
                let sans_name = ["gothic", "hei", "gulim", "dotum", "sans"].iter().any(|k| lower.contains(k));
                let serif = serif_name || (!sans_name && flags & 2 != 0);
                let weight = fd.as_ref().and_then(|f| doc.dict_get_f32(f, b"FontWeight"));
                let slant = fd.as_ref().and_then(|f| doc.dict_get_f32(f, b"ItalicAngle")).unwrap_or(0.0);
                let like = fontsub::classify(&base, flags, weight, slant);
                let prog = match cjk {
                    Some(c) => Some(c).filter(|_| like.bold).and_then(|c| fontsub::load_cjk_style(c, serif, true)).or_else(|| fontsub::load_cjk(c, serif)),
                    None => {
                        order = Some(Order::of(&base));
                        fontsub::load(like)
                    }
                };
                let fallback = fontsub::load_unicode_fallback();
                (prog.or_else(|| fallback.clone()), fallback, true)
            }
        };
        let cid_to_gid = match doc.dict_get(&df, b"CIDToGIDMap") {
            Object::Stream(s) => doc.decode_stream(&s).ok().map(|v| v.chunks(2).map(|c| ((c[0] as u16) << 8) | *c.get(1).unwrap_or(&0) as u16).collect()),
            _ => None,
        };
        // Widths.
        let dw = doc.dict_get_f32(&df, b"DW").unwrap_or(1000.0);
        let mut ranges = Vec::new();
        if let Some(w) = doc.dict_get(&df, b"W").as_array() {
            let mut i = 0;
            while i < w.len() {
                let c1 = doc.resolve(&w[i]).as_int().unwrap_or(0).max(0) as u32;
                match w.get(i + 1).map(|o| doc.resolve(o)) {
                    Some(Object::Array(list)) => {
                        let v: Vec<f32> = list.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect();
                        let n = v.len() as u32;
                        if n > 0 {
                            ranges.push((c1, c1 + n - 1, WidthSpec::List(v)));
                        }
                        i += 2;
                    }
                    Some(o) => {
                        let c2 = o.as_int().unwrap_or(0).max(0) as u32;
                        let wv = w.get(i + 2).map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).unwrap_or(0.0);
                        ranges.push((c1, c2.max(c1), WidthSpec::Const(wv)));
                        i += 3;
                    }
                    None => break,
                }
            }
        }
        ranges.sort_by_key(|r| r.0);
        let dw2 = doc.dict_get(&df, b"DW2").to_f32_array::<2>().map(|a| (a[0], a[1])).unwrap_or((880.0, -1000.0));
        let mut vranges = Vec::new();
        if let Some(w) = doc.dict_get(&df, b"W2").as_array() {
            let mut i = 0;
            while i < w.len() {
                let c1 = doc.resolve(&w[i]).as_int().unwrap_or(0).max(0) as u32;
                match w.get(i + 1).map(|o| doc.resolve(o)) {
                    Some(Object::Array(list)) => {
                        let v: Vec<f32> = list.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect();
                        let t: Vec<(f32, f32, f32)> = v.chunks(3).filter(|c| c.len() == 3).map(|c| (c[0], c[1], c[2])).collect();
                        let n = t.len() as u32;
                        if n > 0 {
                            vranges.push((c1, c1 + n - 1, VSpec::List(t)));
                        }
                        i += 2;
                    }
                    Some(o) => {
                        let c2 = o.as_int().unwrap_or(0).max(0) as u32;
                        let g = |k: usize| w.get(i + k).map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).unwrap_or(0.0);
                        vranges.push((c1, c2.max(c1), VSpec::Const(g(2), g(3), g(4))));
                        i += 5;
                    }
                    None => break,
                }
            }
        }
        vranges.sort_by_key(|r| r.0);
        let to_unicode = load_to_unicode(doc, d);
        let is_unicode = ordering == "UCS" || doc.dict_get(d, b"ToUnicode").as_name().is_some_and(|n| n.starts_with(b"Identity"));
        let matrix = program.as_ref().map(|p| p.matrix()).unwrap_or(Matrix::scale(0.001, 0.001));
        let stripped = match base.find('+') {
            Some(6) => base[7..].to_string(),
            _ => base,
        };
        Some(PdfFont {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name: stripped,
            kind: FontKind::Type0,
            program,
            fallback,
            spare: Default::default(),
            embedded,
            matrix,
            wmode,
            flags,
            code_to_gid: Vec::new(),
            widths: Vec::new(),
            names: Vec::new(),
            cid: Some(CidInfo { cmap, cid_to_gid, widths: CidWidths { dw, ranges, dw2, vranges }, via_unicode, cid_unicode, order, is_unicode }),
            to_unicode,
            type3: None,
            outlines: Mutex::new(Default::default()),
            missing_width: (false, 0.0),
            own_widths: Box::default(),
            clusters: Mutex::default(),
            said: OnceLock::new(),
        })
    }

    // -----------------------------------------------------------------
    // Queries

    /// How wide a glyph is by itself, in ems.
    pub fn natural(&self, gid: u32) -> f32 {
        natural_width(&self.program, &self.fallback, gid).unwrap_or(0.0) / 1000.0
    }

    /// What kind of font it is: by its name and what the file says of it,
    /// or by what the font itself says.
    pub fn kind(&self) -> fontsub::SubstKey {
        let mut k = fontsub::classify(&self.name, self.flags, None, 0.0);
        if let (Some(FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _)), None, 0) = (self.program.as_deref(), &self.cid, self.flags) {
            let style = s.table(b"head").and_then(|h| h.get(45)).copied().unwrap_or(0);
            // OS/2 says italic (or oblique) and bold too, post the slant.
            let os2 = s.table(b"OS/2").and_then(|t| t.get(62..64)).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
            let slant = s.table(b"post").and_then(|t| t.get(4..8)).is_some_and(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]) != 0);
            k.bold |= style & 1 != 0 || os2 & 0x20 != 0;
            k.italic |= style & 2 != 0 || os2 & 0x201 != 0 || slant;
        }
        k
    }

    pub fn is_type3(&self) -> bool {
        self.kind == FontKind::Type3
    }

    /// Splits the next character code off `bytes`: (code, byte length).
    #[inline]
    pub fn next_code(&self, bytes: &[u8]) -> (u32, usize) {
        match &self.cid {
            Some(c) => {
                let (code, n) = c.cmap.next_code(bytes);
                (code, n.max(1))
            }
            None => (bytes[0] as u32, 1),
        }
    }

    fn cid_of(&self, code: u32, len: usize) -> u32 {
        match &self.cid {
            Some(c) => c.cmap.code_to_cid(code, len).unwrap_or(0),
            None => code,
        }
    }

    /// Glyph index for a character code.
    pub fn gid(&self, code: u32, len: usize) -> u32 {
        match &self.cid {
            None => *self.code_to_gid.get(code as usize).unwrap_or(&0),
            Some(c) => {
                let cid = self.cid_of(code, len);
                if c.via_unicode {
                    let Some(ch) = self.unicode(code, len).and_then(|u| u.chars().next()) else { return NOTHING };
                    let find = |ch: char| self.program.as_ref()?.lookup_unicode(ch as u32);
                    // Vertical writing uses the vertical forms of punctuation.
                    if self.wmode == 1 {
                        if let Some(g) = fontsub::vertical_form(ch).and_then(find) {
                            return g;
                        }
                    }
                    return find(ch).or_else(|| from_fallback(&self.fallback, ch)).unwrap_or(NOTHING);
                }
                if let Some(map) = &c.cid_to_gid {
                    return *map.get(cid as usize).unwrap_or(&0) as u32;
                }
                if let Some(cff) = self.program.as_deref().and_then(|p| p.is_cid_cff()) {
                    return cff.gid_for_cid(cid.min(65535) as u16).unwrap_or(0) as u32;
                }
                cid
            }
        }
    }

    /// Horizontal advance (or vertical displacement for wmode 1) in em units.
    pub fn advance(&self, code: u32, len: usize) -> f32 {
        match &self.cid {
            None => match self.widths.get(code as usize) {
                Some(w) if w.is_nan() => {
                    let (always, missing) = self.missing_width;
                    self.own_width(code).filter(|_| !always).unwrap_or(missing) / 1000.0
                }
                w => w.copied().unwrap_or(0.0) / 1000.0,
            },
            Some(c) => {
                let cid = self.cid_of(code, len);
                if self.wmode == 1 {
                    return self.vmetrics(c, cid).0 / 1000.0;
                }
                cid_width(&c.widths, cid) / 1000.0
            }
        }
    }

    fn own_width(&self, code: u32) -> Option<f32> {
        *self.own_widths.get(code as usize)?.get_or_init(|| natural_width(&self.program, &self.fallback, *self.code_to_gid.get(code as usize)?))
    }

    /// Vertical metrics for wmode 1: (w1y, vx, vy) in 1/1000 em.
    fn vmetrics(&self, c: &CidInfo, cid: u32) -> (f32, f32, f32) {
        let w0 = cid_width(&c.widths, cid);
        for (lo, hi, spec) in &c.widths.vranges {
            if cid >= *lo && cid <= *hi {
                return match spec {
                    VSpec::Const(w1, vx, vy) => (*w1, *vx, *vy),
                    VSpec::List(v) => v.get((cid - lo) as usize).copied().unwrap_or((c.widths.dw2.1, w0 / 2.0, c.widths.dw2.0)),
                };
            }
        }
        (c.widths.dw2.1, w0 / 2.0, c.widths.dw2.0)
    }

    /// Glyph origin displacement for vertical writing (em units).
    pub fn vertical_origin(&self, code: u32, len: usize) -> (f32, f32) {
        match &self.cid {
            Some(c) if self.wmode == 1 => {
                let cid = self.cid_of(code, len);
                let (_, vx, vy) = self.vmetrics(c, cid);
                (vx / 1000.0, vy / 1000.0)
            }
            _ => (0.0, 0.0),
        }
    }

    /// How much wider than it is a glyph is drawn: one of a substitute font
    /// is as wide as the one it stands for.
    pub fn hscale(&self, code: u32, gid: u32, advance: f32) -> f32 {
        match &self.cid {
            None if self.embedded => 1.0,
            None => match (self.widths.get(code as usize), self.own_width(code)) {
                (Some(w), Some(own)) if *w > 0.0 && own > 0.0 => (w / own).clamp(0.5, 2.0),
                _ => 1.0,
            },
            Some(c) if c.order.is_some() && advance > 0.0 => match natural_width(&self.program, &self.fallback, gid) {
                Some(w) if w > 0.0 => (advance * 1000.0 / w).clamp(0.5, 2.0),
                _ => 1.0,
            },
            _ => 1.0,
        }
    }

    /// What is shown with the second substitute, and what is not, as runs of
    /// fonts that have one program; `None` when only the first is used.
    pub fn parts(&self, run: &TextRun) -> Option<Vec<TextRun>> {
        let other = |g: &GlyphPos| g.gid >= FALLBACK;
        if !run.glyphs.iter().any(other) {
            return None;
        }
        let spare = self.spare.get_or_init(|| Arc::new(PdfFont::from_program(self.fallback.clone())));
        let runs = run.glyphs.chunk_by(|a, b| other(a) == other(b)).map(|g| {
            if !other(&g[0]) {
                return TextRun { font: run.font.clone(), glyphs: g.to_vec(), wmode: run.wmode };
            }
            let glyphs = g.iter().filter(|g| g.gid != NOTHING).map(|g| GlyphPos { code: self.character(g.code, g.len as usize), gid: g.gid - FALLBACK, ..g.clone() }).collect();
            TextRun { font: spare.clone(), glyphs, wmode: run.wmode }
        });
        Some(runs.filter(|r| !r.glyphs.is_empty()).collect())
    }

    /// True if word spacing applies (single-byte code 32).
    #[inline]
    pub fn is_word_space(&self, code: u32, len: usize) -> bool {
        code == 32 && len == 1
    }

    /// The character that a code stands for: the code itself in fonts that
    /// are not from a PDF.
    pub fn character(&self, code: u32, len: usize) -> u32 {
        if self.to_unicode.is_none() && self.cid.is_none() && self.code_to_gid.is_empty() {
            return code;
        }
        self.unicode(code, len).and_then(|t| t.chars().next()).map_or(0, |c| c as u32)
    }

    /// Unicode text for a character code.
    pub fn unicode(&self, code: u32, len: usize) -> Option<Letters> {
        if self.cid.is_some() || code > 255 || len != 1 {
            return self.find_unicode(code, len);
        }
        let all = self.said.get_or_init(|| (0..256).map(|_| OnceLock::new()).collect());
        all[code as usize].get_or_init(|| self.find_unicode(code, len)).clone()
    }

    fn find_unicode(&self, code: u32, len: usize) -> Option<Letters> {
        if let Some(tu) = &self.to_unicode {
            if let Some(s) = tu.code_to_unicode(code, len) {
                return Some(s);
            }
        }
        match &self.cid {
            None => {
                if let Some(n) = self.names.get(code as usize).and_then(|n| n.as_deref()) {
                    if self.name.to_ascii_lowercase().contains("dingbats") {
                        if let Some(c) = glyphlist::zapf_name_to_unicode(n) {
                            return Some(c.into());
                        }
                    }
                    if let Some(u) = glyphlist::name_to_unicode(n) {
                        return Some(u.as_str().into());
                    }
                }
                if (32..127).contains(&code) {
                    return char::from_u32(code).map(Letters::from);
                }
                None
            }
            Some(c) => {
                // Unicode-based CMaps (UniXXX-UCS2/UTF16) map codes to Unicode directly.
                let n = c.cmap.name();
                if n.contains("UCS2") || n.contains("UTF16") {
                    return char::from_u32(code).map(Letters::from);
                }
                let cid = c.cmap.code_to_cid(code, len)?;
                if let (Some(o), None) = (&c.order, &c.cid_unicode) {
                    // Codes that are mapped to glyphs and said to be Unicode
                    // are Unicode; without the one or the other, the glyph
                    // tells.
                    let gid = c.cid_to_gid.as_ref().map_or(cid, |m| m.get(cid as usize).map_or(0, |g| *g as u32));
                    let known = if c.is_unicode && c.cid_to_gid.is_some() { None } else { o.character(gid) };
                    return known.or_else(|| char::from_u32(code).filter(|_| c.is_unicode)).map(Letters::from);
                }
                // The collection's CID to Unicode table.
                let t = c.cid_unicode.as_ref()?;
                let ch = t.get(cid as usize).copied().filter(|&u| u != 0).and_then(char::from_u32)?;
                // Vertical variants read as the ordinary characters.
                Some(fontsub::horizontal_form(ch).unwrap_or(ch).into())
            }
        }
    }

    /// Glyph outline in em units (cached).
    pub fn outline(&self, gid: u32) -> Option<Arc<Path>> {
        if let Some(p) = self.outlines.lock().unwrap().get(&gid) {
            return p.clone();
        }
        let (program, gid_there) = if gid >= FALLBACK { (&self.fallback, gid - FALLBACK) } else { (&self.program, gid) };
        let p = program.as_ref().filter(|_| gid != NOTHING).and_then(|prog| {
            let mut path = Path::new();
            if prog.glyph_outline(gid_there, &mut path) && !path.is_empty() {
                path.transform(&if gid >= FALLBACK { prog.matrix() } else { self.matrix });
                Some(Arc::new(path))
            } else {
                None
            }
        });
        self.outlines.lock().unwrap().insert(gid, p.clone());
        p
    }
}

/// The glyph of the second substitute for a character.
fn from_fallback(f: &Option<Arc<FontProgram>>, c: char) -> Option<u32> {
    f.as_ref()?.lookup_unicode(c as u32).filter(|g| *g != 0).map(|g| FALLBACK + g)
}

/// How wide a glyph is in its own font, in thousandths of an em.
fn natural_width(program: &Option<Arc<FontProgram>>, fallback: &Option<Arc<FontProgram>>, gid: u32) -> Option<f32> {
    if gid == NOTHING {
        return None;
    }
    let (p, g) = if gid >= FALLBACK { (fallback, gid - FALLBACK) } else { (program, gid) };
    let p = p.as_ref()?;
    p.advance(g).map(|w| w * p.matrix().a * 1000.0)
}

fn cid_width(w: &CidWidths, cid: u32) -> f32 {
    // Binary search for the last range starting <= cid.
    let idx = w.ranges.partition_point(|r| r.0 <= cid);
    for r in w.ranges[..idx].iter().rev().take(4) {
        if cid >= r.0 && cid <= r.1 {
            return match &r.2 {
                WidthSpec::Const(v) => *v,
                WidthSpec::List(l) => l.get((cid - r.0) as usize).copied().unwrap_or(w.dw),
            };
        }
    }
    w.dw
}

fn load_to_unicode(doc: &Document, d: &Dict) -> Option<Arc<CMap>> {
    match doc.dict_get(d, b"ToUnicode") {
        Object::Stream(s) => {
            let data = doc.decode_stream(&s).ok()?;
            CMap::parse(&data, &|n| load_system_cmap(n)).ok().map(Arc::new)
        }
        Object::Name(n) => load_system_cmap(&String::from_utf8_lossy(n.as_bytes())),
        _ => None,
    }
}
