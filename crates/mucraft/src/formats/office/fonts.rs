//! Fonts by family name, from the system's font directories: the family
//! itself, one with the same metrics, or one of the same kind; and fonts for
//! the characters a family lacks.
//!
//! `MUCRAFT_FONTS` names more directories to look in first (separated like
//! `PATH`).

use crate::font::data;
use crate::font::sfnt::SfntFont;
use crate::font::shape::{Shaper, Tag};
use crate::font::{encodings, glyphlist, otl};
use crate::render::font::{FontProgram, PdfFont};
use crate::render::fontsub::{self, classify, load_cjk, load_cjk_style, Cjk, Family};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Characters looked up in a table (Latin, Greek, Cyrillic, Hebrew, Arabic).
const DIRECT: usize = 0x700;

/// A loaded font face in one style.
pub struct Face {
    pub font: Arc<PdfFont>,
    /// `None` on a system without any fonts.
    program: Option<Arc<FontProgram>>,
    /// Font units to em, and what glyphs are narrowed by.
    scale: f32,
    pub squeeze: f32,
    /// The widths of the font it stands in for, and how far its own glyphs
    /// are moved to be in the middle of them.
    widths: Option<Widths>,
    insets: OnceLock<Vec<f32>>,
    /// Line metrics in em: above the baseline, below it, and between lines.
    pub ascent: f32,
    pub descent: f32,
    pub gap: f32,
    /// The style is imitated: the file has no bold or no italic.
    pub fake_bold: bool,
    /// Bold is what was asked for.
    pub bold: bool,
    pub fake_italic: bool,
    /// The family that is not there, nor one as wide.
    pub lost: Option<Arc<str>>,
    /// What shapes text with it.
    shaper: Shaper,
    direct: OnceLock<Vec<(u32, f32)>>,
    others: RwLock<HashMap<char, Option<(u32, f32)>>>,
}

impl Face {
    fn new(program: impl Into<Option<Arc<FontProgram>>>, sub: &Found, bold: bool, italic: bool) -> Face {
        let program = program.into();
        let (ascent, descent, gap) = sub.metrics.or_else(|| program.as_deref().map(line_metrics)).unwrap_or((0.9, 0.25, 0.0));
        let (fake_bold, fake_italic) = (bold && !sub.style.0, italic && !sub.style.1);
        // Text that is slanted or made heavier is italic or bold to readers.
        let mut font = PdfFont::from_program(program.clone());
        font.flags |= if fake_italic { 1 << 6 } else { 0 } | if fake_bold { 1 << 18 } else { 0 };
        Face {
            font: Arc::new(font),
            scale: program.as_ref().map_or(0.001, |p| p.matrix().a),
            program,
            squeeze: sub.squeeze,
            widths: sub.widths,
            insets: OnceLock::new(),
            ascent,
            descent,
            gap,
            fake_bold,
            bold,
            fake_italic,
            lost: None,
            shaper: Shaper::default(),
            direct: OnceLock::new(),
            others: RwLock::default(),
        }
    }

    /// A face of a font that came with a document.
    pub fn of(program: Arc<FontProgram>, style: Style, real: Style) -> Face {
        Face::new(program, &Found::new(PathBuf::new(), real), style.0, style.1)
    }

    pub fn sfnt(&self) -> Option<&SfntFont> {
        match self.program.as_deref()? {
            FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _) => Some(s),
            _ => None,
        }
    }

    /// Characters of one script and direction as glyphs, with distances in
    /// em.
    pub fn shape(&self, text: &[char], rtl: bool, lang: Tag, features: &[(Tag, u32)]) -> Vec<otl::Glyph> {
        let glyph = |c: char| self.glyph(c).map_or(0, |g| g.0);
        let Some(f) = self.sfnt() else {
            let one = |(i, &c): (usize, &char)| {
                let (gid, adv) = self.glyph(c).unwrap_or((0, 0.0));
                let mut g = otl::Glyph::new(gid, c as u32, i as u32);
                g.adv = adv;
                g
            };
            return text.iter().enumerate().map(one).collect();
        };
        let mut g = self.shaper.shape(f, &glyph, text, rtl, lang, features);
        for g in &mut g {
            g.adv *= self.scale * self.squeeze;
            // As far apart as in the font it stands in for.
            if let Some((w, c)) = self.widths.zip(text.get(g.cluster as usize).copied()) {
                if let (Some(w), Some((gid, own))) = (w.of(c), self.natural(c)) {
                    if gid == g.gid {
                        g.adv += w - own;
                        g.dx += (w - own) / 2.0;
                    }
                }
            }
            g.dx *= self.scale * self.squeeze;
            g.dy *= self.scale;
        }
        g
    }

    fn find(&self, c: char) -> Option<(u32, f32)> {
        let (g, own) = self.natural(c)?;
        Some((g, self.widths.and_then(|w| w.of(c)).unwrap_or(own)))
    }

    /// Where in its advance (em) the glyph of a character starts.
    pub fn inset(&self, c: char) -> f32 {
        let Some(w) = self.widths else { return 0.0 };
        let one = |c: char| w.of(c).zip(self.natural(c)).map_or(0.0, |(w, (_, own))| (w - own) / 2.0);
        match self.insets.get_or_init(|| (0..DIRECT as u32).map(|c| char::from_u32(c).map_or(0.0, one)).collect()).get(c as usize) {
            Some(&x) => x,
            None => one(c),
        }
    }

    /// Glyph and its own advance (em).
    fn natural(&self, c: char) -> Option<(u32, f32)> {
        let p = self.program.as_ref()?;
        let g = p.lookup_unicode(c as u32).filter(|&g| g != 0)?;
        Some((g, p.advance(g).unwrap_or(0.0) * self.scale * self.squeeze))
    }

    /// Glyph and advance (em) of a character.
    pub fn glyph(&self, c: char) -> Option<(u32, f32)> {
        if (c as usize) < DIRECT {
            let t = self.direct.get_or_init(|| (0..DIRECT as u32).map(|c| char::from_u32(c).and_then(|c| self.find(c)).unwrap_or((0, 0.0))).collect());
            return Some(t[c as usize]).filter(|g| g.0 != 0);
        }
        if let Some(&g) = self.others.read().unwrap().get(&c) {
            return g;
        }
        let g = self.find(c);
        self.others.write().unwrap().insert(c, g);
        g
    }
}

/// Ascent, descent and line gap as Office uses them: the Windows metrics
/// with what `hhea` has on top, or the typographic ones when the font says so.
fn line_metrics(p: &FontProgram) -> (f32, f32, f32) {
    let (FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _)) = p else { return (0.9, 0.25, 0.0) };
    let em = s.units_per_em().max(1) as f32;
    let get = |t: &[u8], o: usize| t.get(o..o + 2).map(|b| i16::from_be_bytes([b[0], b[1]]) as f32);
    let hhea = s.table(b"hhea").and_then(|t| Some((get(t, 4)?, -get(t, 6)?, get(t, 8)?))).unwrap_or((s.ascender() as f32, -s.descender() as f32, 0.0));
    let (a, d, g) = match s.table(b"OS/2") {
        Some(t) if t.len() >= 78 => {
            let typo = t[62] as u16 * 256 + t[63] as u16;
            if typo & 0x80 != 0 {
                (get(t, 68).unwrap_or(0.0), -get(t, 70).unwrap_or(0.0), get(t, 72).unwrap_or(0.0))
            } else {
                let (a, d) = (get(t, 74).unwrap_or(0.0) as i16 as u16 as f32, get(t, 76).unwrap_or(0.0) as i16 as u16 as f32);
                (a, d, (hhea.2 - (a + d - hhea.0 - hhea.1)).max(0.0))
            }
        }
        _ => hhea,
    };
    if a + d <= 0.0 || a + d > 8.0 * em {
        return (0.9, 0.25, 0.0);
    }
    (a / em, d / em, g.max(0.0) / em)
}

/// A font file for a family and style.
struct Found {
    path: PathBuf,
    index: u32,
    /// Whether the file itself is bold, italic.
    style: (bool, bool),
    squeeze: f32,
    metrics: Option<(f32, f32, f32)>,
    widths: Option<Widths>,
}

impl Found {
    fn new(path: PathBuf, style: (bool, bool)) -> Found {
        Found { path, index: 0, style, squeeze: 1.0, metrics: None, widths: None }
    }
}

/// How the files of a family are named: what follows the stem in regular,
/// bold, italic and bold italic.
type Suffixes = [&'static str; 4];
const DASH: Suffixes = ["-Regular.ttf", "-Bold.ttf", "-Italic.ttf", "-BoldItalic.ttf"];
const DASH_OTF: Suffixes = ["-Regular.otf", "-Bold.otf", "-Italic.otf", "-BoldItalic.otf"];
const URW: Suffixes = ["-Roman.otf", "-Bold.otf", "-Italic.otf", "-BdIta.otf"];
const BOOK: Suffixes = ["-Book.otf", "-Demi.otf", "-BookOblique.otf", "-DemiOblique.otf"];
const BD: Suffixes = [".ttf", "bd.ttf", "i.ttf", "bi.ttf"];
const BZ: Suffixes = [".ttf", "b.ttf", "i.ttf", "z.ttf"];
const DEJAVU: Suffixes = [".ttf", "-Bold.ttf", "-Oblique.ttf", "-BoldOblique.ttf"];
const DEJAVU_SERIF: Suffixes = [".ttf", "-Bold.ttf", "-Italic.ttf", "-BoldItalic.ttf"];

const SANS: &[(&str, Suffixes)] = &[("LiberationSans", DASH), ("Arimo", DASH), ("NimbusSans", DASH_OTF), ("arial", BD), ("DejaVuSans", DEJAVU), ("NotoSans", DASH)];
const SERIF: &[(&str, Suffixes)] = &[("LiberationSerif", DASH), ("Tinos", DASH), ("NimbusRoman", DASH_OTF), ("times", BD), ("DejaVuSerif", DEJAVU_SERIF), ("NotoSerif", DASH)];
const MONO: &[(&str, Suffixes)] = &[("LiberationMono", DASH), ("Cousine", DASH), ("NimbusMonoPS", DASH_OTF), ("cour", BD), ("DejaVuSansMono", DEJAVU)];

/// The files of families whose names do not tell them, and of families with
/// the same metrics, best first.
fn files_of(family: &str) -> &'static [(&'static str, Suffixes)] {
    match family {
        "timesnewroman" | "times" | "timesnewromanps" => &[("times", BD), ("LiberationSerif", DASH), ("Tinos", DASH), ("NimbusRoman", DASH_OTF)],
        "thorndale" | "thorndaleamt" => &[("LiberationSerif", DASH), ("Tinos", DASH), ("times", BD), ("NimbusRoman", DASH_OTF)],
        "albany" | "albanyamt" | "starsuite" => &[("LiberationSans", DASH), ("Arimo", DASH), ("arial", BD), ("NimbusSans", DASH_OTF)],
        "cumberland" | "cumberlandamt" => &[("LiberationMono", DASH), ("Cousine", DASH), ("cour", BD), ("NimbusMonoPS", DASH_OTF)],
        "arial" | "helvetica" | "helveticaneue" | "arialmt" => &[("arial", BD), ("LiberationSans", DASH), ("Arimo", DASH), ("NimbusSans", DASH_OTF)],
        "couriernew" | "courier" => &[("cour", BD), ("LiberationMono", DASH), ("Cousine", DASH), ("NimbusMonoPS", DASH_OTF)],
        "arialnarrow" => &[("ARIALN", [".TTF", "B.TTF", "I.TTF", "BI.TTF"]), ("LiberationSansNarrow", DASH), ("NimbusSansNarrow", ["-Regular.otf", "-Bold.otf", "-Oblique.otf", "-BoldOblique.otf"])],
        "calibri" | "calibribody" => &[("calibri", BZ), ("Carlito", DASH)],
        "calibrilight" => &[("calibril", [".ttf", ".ttf", "i.ttf", "i.ttf"]), ("Carlito", DASH)],
        "cambria" => &[("cambria", [".ttc", "b.ttf", "i.ttf", "z.ttf"]), ("Caladea", DASH)],
        "georgia" => &[("georgia", BZ), ("Gelasio", DASH)],
        "verdana" => &[("verdana", BZ), ("DejaVuSans", DEJAVU)],
        "tahoma" => &[("tahoma", [".ttf", "bd.ttf", ".ttf", "bd.ttf"]), ("DejaVuSansCondensed", DEJAVU)],
        "consolas" => &[("consola", BZ), ("Inconsolata", DASH), ("DejaVuSansMono", DEJAVU)],
        "segoeui" => &[("segoeui", BZ), ("Selawik", DASH), ("OpenSans", DASH), ("NotoSans", DASH)],
        "trebuchetms" => &[("trebuc", [".ttf", "bd.ttf", "it.ttf", "bi.ttf"]), ("FiraSans", DASH)],
        "comicsansms" => &[("comic", BZ), ("ComicNeue", DASH), ("ComicRelief", DASH)],
        "palatinolinotype" | "bookantiqua" | "palatino" => &[("pala", [".ttf", "b.ttf", "i.ttf", "bi.ttf"]), ("P052", URW)],
        "centuryschoolbook" | "century" => &[("CENSCBK", [".TTF", ".TTF", ".TTF", ".TTF"]), ("C059", URW)],
        "bookmanoldstyle" => &[("BOOKOS", [".TTF", "B.TTF", "I.TTF", "BI.TTF"]), ("URWBookman", ["-Light.otf", "-Demi.otf", "-LightItalic.otf", "-DemiItalic.otf"])],
        "centurygothic" => &[("GOTHIC", [".TTF", "B.TTF", "I.TTF", "BI.TTF"]), ("URWGothic", BOOK)],
        "garamond" => &[("GARA", [".TTF", "BD.TTF", "IT.TTF", "BD.TTF"]), ("EBGaramond", DASH)],
        "liberationserif" => &[("LiberationSerif", DASH)],
        "liberationsans" => &[("LiberationSans", DASH)],
        "liberationmono" => &[("LiberationMono", DASH)],
        "dejavusans" => &[("DejaVuSans", DEJAVU)],
        "dejavuserif" => &[("DejaVuSerif", DEJAVU_SERIF)],
        "dejavusansmono" => &[("DejaVuSansMono", DEJAVU)],
        _ => &[],
    }
}

/// Whether a font that was found for a family is that or one as wide.
fn stands_in(family: &str, f: &Found) -> bool {
    if !matches!(family, "verdana" | "tahoma" | "consolas" | "segoeui" | "trebuchetms" | "comicsansms" | "garamond") {
        return true;
    }
    let file = f.path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    files_of(family).first().is_some_and(|n| file.starts_with(&n.0.to_lowercase()))
}

/// Line metrics of common families, and how much narrower than the generic
/// font they are, for when neither they nor a twin are installed.
fn known_metrics(family: &str) -> Option<((f32, f32, f32), f32)> {
    Some(match family {
        "calibri" | "calibribody" | "calibrilight" => ((0.952, 0.269, 0.0), 0.9),
        "cambria" => ((0.95, 0.222, 0.0), 1.04),
        "aptos" | "aptosdisplay" | "aptosnarrow" => ((0.939, 0.282, 0.0), 0.98),
        "segoeui" => ((1.079, 0.251, 0.0), 0.98),
        "verdana" => ((1.005, 0.21, 0.0), 1.15),
        "tahoma" => ((1.0, 0.207, 0.0), 0.98),
        "georgia" => ((0.917, 0.219, 0.0), 1.07),
        _ => return None,
    })
}

/// Line metrics of the fonts of symbols, whose characters come from others.
fn symbol_metrics(family: &str) -> Option<(f32, f32, f32)> {
    Some(match family {
        "wingdings" | "wingdings3" => (0.899, 0.211, 0.0),
        "wingdings2" => (0.843, 0.211, 0.0),
        "webdings" => (0.8, 0.2, 0.0),
        "symbol" => (1.005, 0.22, 0.0),
        _ => return None,
    })
}

/// The widths of characters in fonts that documents use most, so that lines
/// and pages end where they should when another font takes their place.
#[derive(Clone, Copy)]
struct Widths {
    list: &'static [u8],
    em: f32,
}

impl Widths {
    /// The characters they are known of.
    const RANGES: [(u32, u32); 7] = [(0x20, 0x180), (0x218, 0x21C), (0x2B9, 0x2DE), (0x370, 0x500), (0x2010, 0x2045), (0x20A0, 0x20C0), (0x2116, 0x2123)];

    fn new(family: &str, style: Style) -> Option<Widths> {
        const ALL: &[u8] = include_bytes!("widths.bin");
        let (at, em) = match family {
            "calibri" | "calibribody" | "calibrilight" => (0, 2048.0),
            "cambria" => (4, 1000.0),
            _ => return None,
        };
        let n = ALL.len() / 8;
        let at = at + style.0 as usize + 2 * style.1 as usize;
        Some(Widths { list: &ALL[at * n..(at + 1) * n], em })
    }

    fn of(&self, c: char) -> Option<f32> {
        let mut at = 0;
        for (a, b) in Self::RANGES {
            if (a..b).contains(&(c as u32)) {
                let i = 2 * (at + c as u32 - a) as usize;
                let w = u16::from_be_bytes([self.list[i], self.list[i + 1]]);
                return (w > 0).then_some(w as f32 / self.em);
            }
            at += b - a;
        }
        None
    }
}

/// The name in lower case, letters and digits only.
fn normal(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn extra_files() -> &'static HashMap<String, PathBuf> {
    static M: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    M.get_or_init(|| {
        let mut m = HashMap::new();
        for d in std::env::var_os("MUCRAFT_FONTS").iter().flat_map(std::env::split_paths) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                m.entry(e.file_name().to_string_lossy().to_lowercase()).or_insert(e.path());
            }
        }
        m
    })
}

fn find_file(name: &str) -> Option<PathBuf> {
    let lower = name.to_lowercase();
    extra_files().get(&lower).or_else(|| fontsub::font_index().get(&lower)).cloned()
}

/// Every installed face by its normalised family name, read from the files'
/// name tables. Only made when a family cannot be found by file name.
fn by_name() -> &'static HashMap<String, Vec<(PathBuf, u32, bool, bool)>> {
    static M: OnceLock<HashMap<String, Vec<(PathBuf, u32, bool, bool)>>> = OnceLock::new();
    M.get_or_init(|| {
        let files: Vec<&PathBuf> = extra_files().values().chain(fontsub::font_index().values()).collect();
        let found = crate::codec::par_map(&files, |p| {
            let mut v = Vec::new();
            for i in 0..64 {
                let Some(n) = read_names(p, i) else { break };
                v.push((normal(&n.0), i, n.1, n.2));
                if !n.3 {
                    break;
                }
            }
            v
        });
        let mut m: HashMap<String, Vec<(PathBuf, u32, bool, bool)>> = HashMap::new();
        for (p, faces) in files.into_iter().zip(found) {
            for (family, i, b, it) in faces {
                m.entry(family).or_default().push((p.clone(), i, b, it));
            }
        }
        m
    })
}

/// Family, bold, italic and "is a collection" of one face, reading only the
/// tables that tell.
fn read_names(p: &Path, index: u32) -> Option<(String, bool, bool, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(p).ok()?;
    // Most of what is asked for is at the start of the file.
    let mut start = [0; 4096];
    let have = f.read(&mut start).ok()?;
    let mut read = |at: u64, n: usize| -> Option<Vec<u8>> {
        if let Some(b) = start[..have].get(at as usize..(at as usize).saturating_add(n)) {
            return Some(b.to_vec());
        }
        let mut b = vec![0; n];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut b).ok()?;
        Some(b)
    };
    let u32at = |b: &[u8], o: usize| b.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let u16at = |b: &[u8], o: usize| b.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let head = read(0, 12)?;
    let collection = &head[..4] == b"ttcf";
    let base = if collection {
        if index >= u32at(&head, 8)? {
            return None;
        }
        u32at(&read(12 + 4 * index as u64, 4)?, 0)? as u64
    } else {
        0
    };
    let n = u16at(&read(base, 12)?, 4)? as usize;
    let dir = read(base + 12, 16 * n.min(64))?;
    let table = |tag: &[u8; 4]| dir.chunks_exact(16).find(|e| &e[..4] == tag).map(|e| (u32at(e, 8).unwrap() as u64, u32at(e, 12).unwrap() as usize));
    let (at, len) = table(b"name")?;
    let name = read(at, len.min(1 << 16))?;
    let style = table(b"head").and_then(|(at, _)| u16at(&read(at + 44, 2)?, 0)).unwrap_or(0);
    let (count, text) = (u16at(&name, 2)? as usize, u16at(&name, 4)? as usize);
    let mut best: Option<(u8, String)> = None;
    for r in name.get(6..)?.chunks_exact(12).take(count) {
        let f = |i: usize| u16at(r, 2 * i).unwrap();
        // The family, in English from the Windows names if there are any.
        let rank = match (f(0), f(2), f(3)) {
            (3, 0x409, 1) => 3,
            (3, _, 1) => 2,
            (1, _, 1) => 1,
            _ => continue,
        };
        let o = text + f(5) as usize;
        let Some(b) = name.get(o..o + f(4) as usize) else { continue };
        if best.as_ref().is_none_or(|b| b.0 < rank) {
            let s = if f(0) == 3 { b.chunks_exact(2).filter_map(|c| char::from_u32(u16::from_be_bytes([c[0], c[1]]) as u32)).collect() } else { b.iter().map(|&c| c as char).collect() };
            best = Some((rank, s));
        }
    }
    Some((best?.1, style & 1 != 0, style & 2 != 0, collection))
}

/// A part with the kinds of families: "roman", "swiss" or "modern".
pub fn table(list: &[(String, &'static str)]) -> Vec<u8> {
    let mut s = String::from("<fonts>");
    for (n, k) in list {
        s.push_str("<font kind=\"");
        s.push_str(k);
        s.push_str("\" name=\"");
        super::word::escape(&mut s, n);
        s.push_str("\"/>");
    }
    s.push_str("</fonts>");
    s.into_bytes()
}

/// What a document's font table says of a family.
#[derive(Default, Clone)]
pub struct Hint {
    pub alt: Option<String>,
    pub kind: Option<Family>,
}

type Style = (bool, bool);

#[derive(Default)]
pub struct Fonts {
    faces: RwLock<HashMap<(String, Style), Arc<Face>>>,
    /// Faces for characters that a family lacks, by script and style.
    spare: RwLock<HashMap<(Script, Style, bool), Vec<Arc<Face>>>>,
    hints: RwLock<HashMap<String, Hint>>,
    embedded: RwLock<HashMap<(String, Style), Arc<FontProgram>>>,
    /// The habits of the reader, for charts.
    pub place: Option<&'static super::locale::Locale>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Script {
    Common,
    Cjk(Cjk),
    Named(&'static str),
    Emoji,
}

fn program(path: &Path, index: u32) -> Option<Arc<FontProgram>> {
    type Programs = Mutex<HashMap<(PathBuf, u32), Option<Arc<FontProgram>>>>;
    static C: OnceLock<Programs> = OnceLock::new();
    let c = C.get_or_init(Default::default);
    if let Some(p) = c.lock().unwrap().get(&(path.to_path_buf(), index)) {
        return p.clone();
    }
    let p = data::open(path)
        .ok()
        .and_then(|d| if d.starts_with(b"ttcf") { FontProgram::from_sfnt_index(d, index) } else { FontProgram::from_file_bytes(d) })
        .map(Arc::new);
    c.lock().unwrap().insert((path.to_path_buf(), index), p.clone());
    p
}

/// The first of `files` that is installed, in the style if it has it.
fn pick(files: &[(&str, Suffixes)], (bold, italic): Style) -> Option<Found> {
    for (stem, suffix) in files {
        for (i, style) in [(bold as usize + 2 * italic as usize, (bold, italic)), (bold as usize, (bold, false)), (2 * italic as usize, (false, italic)), (0, (false, false))] {
            if let Some(p) = find_file(&format!("{stem}{}", suffix[i])) {
                // Families without a style of their own repeat a file.
                let real = suffix.iter().position(|s| s == &suffix[i]).unwrap_or(i);
                return Some(Found::new(p, (style.0 && real & 1 != 0, style.1 && real & 2 != 0)));
            }
        }
    }
    None
}

/// The program of a family that is installed, or of one with its metrics.
pub fn installed_program(family: &str, bold: bool, italic: bool) -> Option<Arc<FontProgram>> {
    let f = Fonts::installed(&normal(family), (bold, italic))?;
    program(&f.path, f.index)
}

impl Fonts {
    pub fn new() -> Fonts {
        Fonts::default()
    }

    /// The kinds of families that another format tells, from the part that
    /// [`table`] makes.
    pub fn kinds(&self, part: Option<super::dom::Dom>) {
        for f in part.iter().flat_map(|d| d.root().elements()) {
            let kind = match f.attr("kind") {
                Some("roman") => Family::Serif,
                Some("swiss") => Family::Sans,
                Some("modern") => Family::Mono,
                _ => continue,
            };
            if let Some(n) = f.attr_text("name") {
                self.hint(&n, Hint { kind: Some(kind), ..Hint::default() });
            }
        }
    }

    pub fn hint(&self, family: &str, h: Hint) {
        self.hints.write().unwrap().insert(normal(family), h);
    }

    /// Adds a font that came with the document.
    pub fn embed(&self, family: &str, bold: bool, italic: bool, data: Vec<u8>) {
        if let Some(p) = FontProgram::from_file_bytes(data) {
            self.embedded.write().unwrap().insert((normal(family), (bold, italic)), Arc::new(p));
        }
    }

    /// The face for a family, always the same for the same arguments.
    pub fn face(&self, family: &str, bold: bool, italic: bool) -> Arc<Face> {
        let key = (family.to_string(), (bold, italic));
        if let Some(f) = self.faces.read().unwrap().get(&key) {
            return f.clone();
        }
        let f = self.load(family, (bold, italic));
        self.faces.write().unwrap().entry(key).or_insert(f).clone()
    }

    /// The face of a family that is installed itself, or as one with the
    /// same metrics.
    pub fn exact(&self, family: &str, bold: bool, italic: bool) -> Option<Arc<Face>> {
        const SAME: [&str; 15] = [
            "arial", "helvetica", "arialmt", "timesnewroman", "times", "couriernew", "courier", "calibri", "cambria", "arialnarrow", "liberationserif", "liberationsans", "liberationmono", //
            "dejavusans", "dejavusansmono",
        ];
        let name = normal(family);
        let found = if SAME.contains(&&name[..]) {
            Self::installed(&name, (bold, italic))
        } else {
            let plain = family.replace(' ', "");
            let files = [(&plain[..], DASH), (&plain[..], DASH_OTF), (&plain[..], DEJAVU)];
            pick(&files, (bold, italic)).or_else(|| Self::named(&name, (bold, italic)))
        }?;
        let key = (format!("={family}"), (bold, italic));
        if let Some(f) = self.faces.read().unwrap().get(&key) {
            return Some(f.clone());
        }
        let f = Arc::new(Face::new(program(&found.path, found.index)?, &found, bold, italic));
        Some(self.faces.write().unwrap().entry(key).or_insert(f).clone())
    }

    fn load(&self, family: &str, style: Style) -> Arc<Face> {
        let name = normal(family);
        {
            let e = self.embedded.read().unwrap();
            for s in [style, (style.0, false), (false, style.1), (false, false)] {
                if let Some(p) = e.get(&(name.clone(), s)) {
                    return Arc::new(Face::new(p.clone(), &Found::new(PathBuf::new(), s), style.0, style.1));
                }
            }
        }
        let hint = self.hints.read().unwrap().get(&name).cloned().unwrap_or_default();
        let own = Self::installed(&name, style);
        let alike = own.as_ref().is_some_and(|f| stands_in(&name, f)) || name.is_empty() || symbol_char(family, 'a').is_some();
        let installed = own.or_else(|| hint.alt.iter().flat_map(|a| a.split(',')).find_map(|a| Self::installed(&normal(a), style)));
        let found = installed.or_else(|| {
            let kind = match hint.kind {
                Some(k) if known_metrics(&name).is_none() => k,
                _ => classify(family, 0, None, 0.0).family,
            };
            let files = match kind {
                Family::Serif => SERIF,
                Family::Mono => MONO,
                _ => SANS,
            };
            let mut f = pick(files, style)?;
            if let Some((m, squeeze)) = known_metrics(&name) {
                (f.metrics, f.squeeze, f.widths) = (Some(m), squeeze, Widths::new(&name, style));
            }
            Some(f)
        });
        let loaded = found.and_then(|mut f| {
            f.metrics = symbol_metrics(&name).or(f.metrics);
            Some((program(&f.path, f.index)?, f))
        });
        match loaded {
            Some((p, f)) => {
                let mut face = Face::new(p, &f, style.0, style.1);
                face.lost = (!alike && f.widths.is_none()).then(|| family.into());
                Arc::new(face)
            }
            None => {
                // No font file at all: whatever PDF substitution finds.
                let p = fontsub::load(classify(family, 0, style.0.then_some(700.0), if style.1 { 12.0 } else { 0.0 }));
                Arc::new(Face::new(p, &Found::new(PathBuf::new(), style), style.0, style.1))
            }
        }
    }

    fn installed(name: &str, style: Style) -> Option<Found> {
        if let Some(f) = pick(files_of(name), style) {
            return Some(f);
        }
        if !files_of(name).is_empty() || known_metrics(name).is_some() || name.is_empty() {
            return None;
        }
        // Most files are named like the family.
        if let Some(f) = pick(&[(name, DASH), (name, DASH_OTF), (name, DEJAVU)], style) {
            return Some(f);
        }
        Self::named(name, style)
    }

    fn named(name: &str, style: Style) -> Option<Found> {
        let v = by_name().get(name)?;
        let (p, i, b, it) = v.iter().max_by_key(|(p, _, b, i)| (*b == style.0) as u8 * 2 + (*i == style.1) as u8 * 2 + p.to_string_lossy().contains("Regular") as u8)?;
        Some(Found { index: *i, ..Found::new(p.clone(), (*b, *it)) })
    }

    /// The face that has a character, with its glyph and advance: `face`, or
    /// a spare one. `None` when no font has it.
    pub fn glyph(&self, face: &Arc<Face>, c: char, serif: bool) -> Option<(Arc<Face>, u32, f32)> {
        if let Some((g, a)) = face.glyph(c) {
            return Some((face.clone(), g, a));
        }
        let script = script_of(c);
        let style = (face.bold, false);
        let key = (script, style, serif);
        let known = self.spare.read().unwrap().get(&key).cloned();
        let list = match known {
            Some(l) => l,
            None => {
                let l = spare_faces(script, style, serif);
                self.spare.write().unwrap().entry(key).or_insert(l).clone()
            }
        };
        list.iter().find_map(|f| f.glyph(c).map(|(g, a)| (f.clone(), g, a)))
    }
}

fn script_of(c: char) -> Script {
    match c as u32 {
        0x0530..=0x058F => Script::Named("Armenian"),
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => Script::Named("Hebrew"),
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => Script::Named("Arabic"),
        0x0900..=0x097F => Script::Named("Devanagari"),
        0x0980..=0x09FF => Script::Named("Bengali"),
        0x0A00..=0x0A7F => Script::Named("Gurmukhi"),
        0x0A80..=0x0AFF => Script::Named("Gujarati"),
        0x0B80..=0x0BFF => Script::Named("Tamil"),
        0x0C00..=0x0C7F => Script::Named("Telugu"),
        0x0C80..=0x0CFF => Script::Named("Kannada"),
        0x0D00..=0x0D7F => Script::Named("Malayalam"),
        0x0D80..=0x0DFF => Script::Named("Sinhala"),
        0x0E00..=0x0E7F => Script::Named("Thai"),
        0x0E80..=0x0EFF => Script::Named("Lao"),
        0x10A0..=0x10FF | 0x1C90..=0x1CBF => Script::Named("Georgian"),
        0x1200..=0x139F => Script::Named("Ethiopic"),
        0x1780..=0x17FF => Script::Named("Khmer"),
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF => Script::Cjk(Cjk::Korea),
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => Script::Cjk(Cjk::Japan),
        0x2E80..=0x303F | 0x3100..=0x312F | 0x31A0..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF => Script::Cjk(Cjk::Gb),
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF => Script::Emoji,
        _ => Script::Common,
    }
}

fn spare_faces(script: Script, style: Style, serif: bool) -> Vec<Arc<Face>> {
    let mut out: Vec<Arc<Face>> = Vec::new();
    let mut add = |f: Option<Found>| {
        if let Some((p, f)) = f.and_then(|f| Some((program(&f.path, f.index)?, f))) {
            out.push(Arc::new(Face::new(p, &f, style.0, style.1)));
        }
    };
    match script {
        Script::Cjk(c) => {
            let bold = style.0.then(|| load_cjk_style(c, serif, true)).flatten();
            if let Some(p) = bold {
                return vec![Arc::new(Face::new(p, &Found::new(PathBuf::new(), (true, false)), true, false))];
            }
            if let Some(p) = load_cjk(c, serif) {
                return vec![Arc::new(Face::new(p, &Found::new(PathBuf::new(), (false, false)), style.0, style.1))];
            }
        }
        Script::Named(n) => {
            for stem in [format!("Noto{}{n}", if serif { "Serif" } else { "Sans" }), format!("NotoSans{n}"), format!("NotoNaskh{n}"), format!("NotoSerif{n}")] {
                add(pick(&[(&stem, DASH), (&stem, DASH_OTF)], style));
            }
            for f in ["Lohit-Devanagari.ttf", "Loma.otf", "Garuda.ttf", "KhmerOS.ttf", "LohitDevanagari.ttf"] {
                add(find_file(f).map(|p| Found::new(p, (false, false))));
            }
        }
        Script::Emoji => {
            for f in ["Symbola.ttf", "NotoEmoji-Regular.ttf", "NotoSansSymbols2-Regular.ttf", "NotoSansSymbols-Regular.ttf", "seguisym.ttf"] {
                add(find_file(f).map(|p| Found::new(p, (false, false))));
            }
        }
        Script::Common => {}
    }
    let (a, b) = if serif { (SERIF, SANS) } else { (SANS, SERIF) };
    add(pick(&a[..1], style));
    add(pick(&[("DejaVuSans", DEJAVU)], style));
    add(pick(&b[..1], style));
    for f in ["NotoSansMath-Regular.ttf", "NotoSansSymbols2-Regular.ttf", "NotoSansSymbols-Regular.ttf", "FreeSerif.ttf", "FreeSans.ttf", "Symbola.ttf"] {
        add(find_file(f).map(|p| Found::new(p, (false, false))));
    }
    out
}

/// What a character means in the symbol fonts, which number their glyphs
/// themselves (from U+F000, or as ASCII); `None` for other fonts.
pub fn symbol_char(family: &str, c: char) -> Option<char> {
    let code = match c as u32 {
        v @ 0x20..=0xFF => v as usize,
        v @ 0xF020..=0xF0FF => v as usize - 0xF000,
        _ => return None,
    };
    match normal(family).as_str() {
        "symbol" => glyphlist::name_to_unicode(encodings::SYMBOL[code]?)?.chars().next(),
        "wingdings" => wingdings(code),
        // The signs that equation editors take from it.
        "mtextra" => Some(match code {
            0x4B => '…',
            0x4C => '⋯',
            0x4D => '⋮',
            0x4E => '⋰',
            0x4F => '⋱',
            0x60 => '′',
            0x6C => 'ℓ',
            0x68 => 'ℏ',
            0x6D => '∓',
            0x6F => '∘',
            0x70 => '≺',
            0x66 => '≻',
            _ => return None,
        }),
        "webdings" => Some(match code {
            0x61 => '✔',
            0x72 => '✖',
            0x63 | 0x67 => '■',
            0x6E => '●',
            0x34 => '▶',
            0x33 => '◀',
            0x35 => '▲',
            0x36 => '▼',
            0x59 => '♥',
            _ => return None,
        }),
        "wingdings2" => Some(match code {
            0x50 | 0x52 => '☑',
            0x4F | 0x51 => '☒',
            0x54 => '☒',
            0x97 => '●',
            0xA2 | 0xA1 => '■',
            0xA3 => '□',
            0xAE => '◆',
            0x3E => '✓',
            _ => return None,
        }),
        "wingdings3" => Some(match code {
            0x7D | 0x84 => '▶',
            0x75 => '◀',
            0x70 => '▲',
            0x71 => '▼',
            0x22 => '→',
            0x21 => '←',
            0x23 => '↑',
            0x24 => '↓',
            _ => return None,
        }),
        _ => None,
    }
}

/// The characters of Wingdings in Unicode (those that have one).
fn wingdings(code: usize) -> Option<char> {
    const T: &str = "\x20✏✂✁👓🕭🕮🕯🕿✆🖂🖃📪📫📬📭📁📂📄🗏🗐🗄⌛🖮🖰🖲🖳🖴🖫🖬✇✍\
🖎✌👌👍👎☜☞☝☟🖐☺😐☹💣☠🏳🏱✈☼💧❄🕆✞🕈✠✡☪☯ॐ☸♈♉\
♊♋♌♍♎♏♐♑♒♓🙰🙵●🔾■□🞐❑❒⬧⧫◆❖⬥⌧⮹⌘🏵🏶🙶🙷 \
⓪①②③④⑤⑥⑦⑧⑨⑩⓿❶❷❸❹❺❻❼❽❾❿🙢🙠🙡🙣🙞🙜🙝🙟·•\
▪⚪🞆🞈◉◎🔿▪◻🟂✦★✶✴✹✵⯐⌖⟡⌑⯑✪✰🕐🕑🕒🕓🕔🕕🕖🕗🕘\
🕙🕚🕛⮰⮱⮲⮳⮴⮵⮶⮷🙪🙫🙕🙔🙗🙖🙐🙑🙒🙓⌫⌦⮘⮚⮙⮛⮈⮊⮉⮋🡨\
🡪🡩🡫🡬🡭🡯🡮🡸🡺🡹🡻🡼🡽🡿🡾⇦⇨⇧⇩⬄⇳⬁⬀⬃⬂🢬🢭✗✓☒☑⊞";
    // Arrows and marks that few fonts have, as ones that most do.
    let c = T.chars().nth(code.checked_sub(0x20)?)?;
    Some(match c {
        '⮘' => '◀',
        '⮚' => '➤',
        '🡨' => '←',
        '🡪' => '→',
        '🡩' => '↑',
        '🡫' => '↓',
        '🡺' => '➔',
        '🡸' => '⬅',
        '⬧' | '⬥' => '◆',
        '🞐' => '❏',
        '◻' => '□',
        ' ' if code != 0x20 => return None,
        c => c,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imitated_styles_are_read_as_such() {
        let regular = crate::render::fontsub::load(crate::render::fontsub::classify("Helvetica", 0, None, 0.0));
        let face = |bold, italic, real| Face::new(regular.clone(), &Found::new(PathBuf::new(), real), bold, italic);
        let k = face(true, true, (false, false)).font.kind();
        assert!(k.bold && k.italic);
        let k = face(false, true, (false, true)).font.kind();
        assert!(!k.bold && !k.italic, "a real italic face says so itself");
        let k = face(false, false, (false, false)).font.kind();
        assert!(!k.bold && !k.italic);
    }

    #[test]
    fn symbols() {
        assert_eq!(symbol_char("Symbol", '\u{F0B7}'), Some('•'));
        assert_eq!(symbol_char("Wingdings", '\u{F0A7}'), Some('▪'));
        assert_eq!(symbol_char("Wingdings", '\u{F0FC}'), Some('✓'));
        assert_eq!(symbol_char("Wingdings", 'l'), Some('●'));
        assert_eq!(symbol_char("Wingdings", 'n'), Some('■'));
        assert_eq!(symbol_char("Wingdings", 'v'), Some('❖'));
        assert_eq!(symbol_char("Wingdings", '\u{F0D8}'), Some('➤'));
        assert_eq!(symbol_char("Wingdings", '\u{F0E8}'), Some('➔'));
        assert_eq!(symbol_char("Arial", 'a'), None);
    }

    #[test]
    fn stand_ins_have_the_widths_of_the_font() {
        let w = |family, style, c| Widths::new(family, style).unwrap().of(c).unwrap();
        assert_eq!(w("calibri", (false, false), 'a'), 981.0 / 2048.0);
        assert_eq!(w("calibri", (true, true), 'W'), 1857.0 / 2048.0);
        assert_eq!(w("cambria", (false, true), 'a'), 0.515);
        assert!(w("calibri", (false, false), 'Ж') > 0.5 && w("calibri", (false, false), '€') > 0.4);
        assert!(Widths::new("arial", (false, false)).is_none() && Widths::new("calibri", (false, false)).unwrap().of('漢').is_none());
        let f = Fonts::new().face("Calibri", false, false);
        if let Some((_, a)) = f.glyph('a') {
            assert!((a - 0.479).abs() < 0.001, "{a}");
            assert!(f.inset('a').abs() < 0.1 && f.inset('漢') == 0.0);
        }
    }

    #[test]
    fn faces_have_metrics_and_styles() {
        let f = Fonts::new();
        let a = f.face("Times New Roman", false, false);
        assert!(Arc::ptr_eq(&a, &f.face("Times New Roman", false, false)));
        // With any usable font installed.
        if let Some((_, w)) = a.glyph('m') {
            let line = a.ascent + a.descent + a.gap;
            assert!(w > 0.3 && w < 1.2 && line > 0.9 && line < 1.6, "{w} {line}");
        }
    }
}
