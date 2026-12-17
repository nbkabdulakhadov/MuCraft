//! Substitutes for non-embedded fonts, loaded at runtime from the system
//! font directories (no fonts are bundled, keeping MuCraft MIT-clean).

use super::font::FontProgram;
use crate::font::data::FontData;
use crate::font::sfnt::SfntFont;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    Sans,
    Serif,
    Mono,
    Symbol,
    Dingbats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubstKey {
    pub family: Family,
    pub bold: bool,
    pub italic: bool,
}

const DIRS: &[&str] = &[
    "/usr/share/fonts/type1/urw-base35",
    "/usr/share/fonts/opentype/urw-base35",
    "/usr/share/fonts/urw-base35",
    "/usr/share/fonts/type1/gsfonts",
    "/usr/share/fonts/truetype/liberation",
    "/usr/share/fonts/truetype/liberation2",
    "/usr/share/fonts/liberation",
    "/usr/share/fonts/truetype/dejavu",
    "/usr/share/fonts/dejavu",
    "/usr/share/fonts/TTF",
    "/usr/share/fonts/truetype/freefont",
    "/Library/Fonts",
    "/System/Library/Fonts",
    "/System/Library/Fonts/Supplemental",
    "C:\\Windows\\Fonts",
];

fn candidates(k: SubstKey) -> Vec<&'static str> {
    let style = match (k.bold, k.italic) {
        (false, false) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (true, true) => 3,
    };
    match k.family {
        Family::Sans => match style {
            0 => vec!["NimbusSans-Regular.t1", "NimbusSans-Regular.otf", "n019003l.pfb", "LiberationSans-Regular.ttf", "DejaVuSans.ttf", "Arial.ttf", "arial.ttf"],
            1 => vec!["NimbusSans-Bold.t1", "NimbusSans-Bold.otf", "n019004l.pfb", "LiberationSans-Bold.ttf", "DejaVuSans-Bold.ttf", "Arial Bold.ttf", "arialbd.ttf"],
            2 => vec!["NimbusSans-Italic.t1", "NimbusSans-Italic.otf", "n019023l.pfb", "LiberationSans-Italic.ttf", "DejaVuSans-Oblique.ttf", "Arial Italic.ttf", "ariali.ttf"],
            _ => vec!["NimbusSans-BoldItalic.t1", "NimbusSans-BoldItalic.otf", "n019024l.pfb", "LiberationSans-BoldItalic.ttf", "DejaVuSans-BoldOblique.ttf", "Arial Bold Italic.ttf", "arialbi.ttf"],
        },
        Family::Serif => match style {
            0 => vec!["NimbusRoman-Regular.t1", "NimbusRoman-Regular.otf", "n021003l.pfb", "LiberationSerif-Regular.ttf", "DejaVuSerif.ttf", "Times New Roman.ttf", "times.ttf"],
            1 => vec!["NimbusRoman-Bold.t1", "NimbusRoman-Bold.otf", "n021004l.pfb", "LiberationSerif-Bold.ttf", "DejaVuSerif-Bold.ttf", "Times New Roman Bold.ttf", "timesbd.ttf"],
            2 => vec!["NimbusRoman-Italic.t1", "NimbusRoman-Italic.otf", "n021023l.pfb", "LiberationSerif-Italic.ttf", "DejaVuSerif-Italic.ttf", "Times New Roman Italic.ttf", "timesi.ttf"],
            _ => vec!["NimbusRoman-BoldItalic.t1", "NimbusRoman-BoldItalic.otf", "n021024l.pfb", "LiberationSerif-BoldItalic.ttf", "DejaVuSerif-BoldItalic.ttf", "Times New Roman Bold Italic.ttf", "timesbi.ttf"],
        },
        Family::Mono => match style {
            0 => vec!["NimbusMonoPS-Regular.t1", "NimbusMonoPS-Regular.otf", "n022003l.pfb", "LiberationMono-Regular.ttf", "DejaVuSansMono.ttf", "Courier New.ttf", "cour.ttf"],
            1 => vec!["NimbusMonoPS-Bold.t1", "NimbusMonoPS-Bold.otf", "n022004l.pfb", "LiberationMono-Bold.ttf", "DejaVuSansMono-Bold.ttf", "Courier New Bold.ttf", "courbd.ttf"],
            2 => vec!["NimbusMonoPS-Italic.t1", "NimbusMonoPS-Italic.otf", "n022023l.pfb", "LiberationMono-Italic.ttf", "DejaVuSansMono-Oblique.ttf", "Courier New Italic.ttf", "couri.ttf"],
            _ => vec!["NimbusMonoPS-BoldItalic.t1", "NimbusMonoPS-BoldItalic.otf", "n022024l.pfb", "LiberationMono-BoldItalic.ttf", "DejaVuSansMono-BoldOblique.ttf", "Courier New Bold Italic.ttf", "courbi.ttf"],
        },
        Family::Symbol => vec!["StandardSymbolsPS.t1", "StandardSymbolsPS.otf", "s050000l.pfb", "Symbol.ttf", "symbol.ttf"],
        Family::Dingbats => vec!["D050000L.t1", "D050000L.otf", "d050000l.pfb"],
    }
}

pub(crate) fn find_file(name: &str) -> Option<PathBuf> {
    for d in DIRS {
        let p = Path::new(d).join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Classifies a PDF base font name (and descriptor flags) into a substitute.
pub fn classify(base_font: &str, flags: u32, weight: Option<f32>, italic_angle: f32) -> SubstKey {
    // Strip subset tag "ABCDEF+".
    let name = match base_font.find('+') {
        Some(6) => &base_font[7..],
        _ => base_font,
    };
    let lower = name.to_ascii_lowercase();
    let family = if lower.contains("dingbat") {
        Family::Dingbats
    } else if lower == "symbol" || lower.starts_with("symbol,") || lower.starts_with("symbol-") || lower.contains("symbolmt") {
        Family::Symbol
    } else if lower.contains("courier") || lower.contains("mono") || lower.contains("consol") || flags & 1 != 0 {
        Family::Mono
    } else if lower.contains("times")
        || lower.contains("roman")
        || lower.contains("serif") && !lower.contains("sans")
        || lower.contains("georgia")
        || lower.contains("garamond")
        || lower.contains("cambria")
        || lower.contains("book")
        || lower.contains("minion")
        || (flags & 2 != 0 && !lower.contains("arial") && !lower.contains("helvet"))
    {
        Family::Serif
    } else {
        Family::Sans
    };
    let bold = lower.contains("bold")
        || lower.contains("black")
        || lower.contains("heavy")
        || lower.contains("semibold")
        || lower.contains("demi")
        || weight.map(|w| w >= 600.0).unwrap_or(false)
        || flags & (1 << 18) != 0;
    let italic = lower.contains("italic") || lower.contains("oblique") || italic_angle.abs() > 0.5 || flags & (1 << 6) != 0;
    SubstKey { family, bold, italic: italic && !matches!(family, Family::Symbol | Family::Dingbats) }
}

type Cache = Mutex<HashMap<SubstKey, Option<Arc<FontProgram>>>>;

fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Loads (and caches) the substitute font program for `key`.
pub fn load(key: SubstKey) -> Option<Arc<FontProgram>> {
    if let Some(v) = cache().lock().unwrap().get(&key) {
        return v.clone();
    }
    let mut found = None;
    for cand in candidates(key) {
        if let Some(path) = find_file(cand) {
            if let Ok(data) = FontData::open(&path) {
                if let Some(p) = FontProgram::from_file_bytes(data) {
                    found = Some(Arc::new(p));
                    break;
                }
            }
        }
    }
    if found.is_none() && key.bold {
        found = load(SubstKey { bold: false, ..key });
    }
    if found.is_none() && key.italic {
        found = load(SubstKey { italic: false, ..key });
    }
    if found.is_none() && key.family != Family::Sans {
        found = load(SubstKey { family: Family::Sans, bold: key.bold, italic: key.italic });
    }
    cache().lock().unwrap().insert(key, found.clone());
    found
}

/// A broad-coverage Unicode font (for CID fonts without embedded programs).
pub fn load_unicode_fallback() -> Option<Arc<FontProgram>> {
    static F: OnceLock<Option<Arc<FontProgram>>> = OnceLock::new();
    F.get_or_init(|| {
        for cand in ["DejaVuSans.ttf", "LiberationSans-Regular.ttf", "NotoSans-Regular.ttf", "FreeSans.ttf", "Arial Unicode.ttf", "Arial.ttf", "arial.ttf"] {
            if let Some(path) = find_file(cand) {
                if let Ok(data) = FontData::open(&path) {
                    if let Some(p) = FontProgram::from_file_bytes(data) {
                        return Some(Arc::new(p));
                    }
                }
            }
        }
        None
    })
    .clone()
}

/// A CJK character collection (CIDSystemInfo /Ordering).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cjk {
    Japan,
    /// Simplified Chinese (Adobe-GB1).
    Gb,
    /// Traditional Chinese (Adobe-CNS1).
    Cns,
    Korea,
}

impl Cjk {
    /// From an /Ordering, or a predefined CMap's name.
    pub fn from_ordering(o: &str) -> Option<Cjk> {
        let l = o.to_ascii_lowercase();
        Some(if l.contains("japan") || l.contains("jis") || l.contains("rksj") || l.starts_with("78") || l.starts_with("83pv") || l.starts_with("90") || l.contains("ext-") || l.contains("hojo") {
            Cjk::Japan
        } else if l.contains("gb") {
            Cjk::Gb
        } else if l.contains("cns") || l.contains("b5") || l.contains("eten") || l.contains("hkscs") || l.contains("hk") {
            Cjk::Cns
        } else if l.contains("korea") || l.contains("ksc") || l.contains("uhc") || l.contains("ks-") || l.starts_with("uniks") {
            Cjk::Korea
        } else {
            return None;
        })
    }

    /// The tag of the region in font family names ("Noto Sans CJK JP").
    fn tags(self) -> &'static [&'static str] {
        match self {
            Cjk::Japan => &[" JP", "Japanese", "Gothic", "Mincho", "IPA"],
            Cjk::Gb => &[" SC", "Simplified", "GB", "Hei", "Song"],
            Cjk::Cns => &[" TC", "Traditional", "Ming", " HK"],
            Cjk::Korea => &[" KR", "Korean", "Batang", "Dotum", "Gulim"],
        }
    }

    fn files(self, serif: bool) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = Vec::new();
        let (noto_sans, noto_serif): (&[&str], &[&str]) = match self {
            Cjk::Japan => (&["NotoSansCJKjp-Regular.otf", "NotoSansJP-Regular.otf"], &["NotoSerifCJKjp-Regular.otf", "NotoSerifJP-Regular.otf"]),
            Cjk::Gb => (&["NotoSansCJKsc-Regular.otf", "NotoSansSC-Regular.otf"], &["NotoSerifCJKsc-Regular.otf", "NotoSerifSC-Regular.otf"]),
            Cjk::Cns => (&["NotoSansCJKtc-Regular.otf", "NotoSansTC-Regular.otf"], &["NotoSerifCJKtc-Regular.otf", "NotoSerifTC-Regular.otf"]),
            Cjk::Korea => (&["NotoSansCJKkr-Regular.otf", "NotoSansKR-Regular.otf"], &["NotoSerifCJKkr-Regular.otf", "NotoSerifKR-Regular.otf"]),
        };
        let native_serif: &[&str] = match self {
            Cjk::Japan => &["ipam.ttf", "ipamp.ttf", "ipaexm.ttf", "TakaoMincho.ttf", "msmincho.ttc", "Hiragino Mincho ProN W3.otf", "ヒラギノ明朝 ProN W3.ttc"],
            Cjk::Gb => &["uming.ttc", "simsun.ttc", "Songti.ttc", "STSong.ttf"],
            Cjk::Cns => &["uming.ttc", "mingliu.ttc", "Songti.ttc"],
            Cjk::Korea => &["UnBatang.ttf", "batang.ttc", "AppleMyungjo.ttf", "NanumMyeongjo.ttf"],
        };
        let native_sans: &[&str] = match self {
            Cjk::Japan => &["ipag.ttf", "ipagp.ttf", "ipaexg.ttf", "TakaoGothic.ttf", "msgothic.ttc", "YuGothR.ttc", "Hiragino Sans GB.ttc", "ヒラギノ角ゴシック W3.ttc"],
            Cjk::Gb => &["wqy-microhei.ttc", "wqy-zenhei.ttc", "msyh.ttc", "simhei.ttf", "PingFang.ttc", "Hiragino Sans GB.ttc"],
            Cjk::Cns => &["wqy-microhei.ttc", "wqy-zenhei.ttc", "msjh.ttc", "PingFang.ttc", "ukai.ttc"],
            Cjk::Korea => &["UnDotum.ttf", "NanumGothic.ttf", "malgun.ttf", "gulim.ttc", "AppleGothic.ttf", "AppleSDGothicNeo.ttc"],
        };
        let (first_noto, first_native, other_noto, other_native) = if serif { (noto_serif, native_serif, noto_sans, native_sans) } else { (noto_sans, native_sans, noto_serif, native_serif) };
        v.extend(first_noto);
        v.push(if serif { "NotoSerifCJK-Regular.ttc" } else { "NotoSansCJK-Regular.ttc" });
        v.extend(first_native);
        v.extend(other_noto);
        v.push(if serif { "NotoSansCJK-Regular.ttc" } else { "NotoSerifCJK-Regular.ttc" });
        v.extend(other_native);
        v.extend(["DroidSansFallbackFull.ttf", "DroidSansFallback.ttf", "NotoSansCJK.ttc", "ArialUnicode.ttf", "Arial Unicode.ttf", "ARIALUNI.TTF"]);
        v
    }
}

/// Lower-case file name -> path of every font file under the system font
/// directories (scanned once).
pub(crate) fn font_index() -> &'static HashMap<String, PathBuf> {
    static I: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    I.get_or_init(|| {
        let mut roots: Vec<PathBuf> = ["/usr/share/fonts", "/usr/local/share/fonts", "/Library/Fonts", "/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "C:\\Windows\\Fonts"].iter().map(PathBuf::from).collect();
        if let Some(h) = std::env::var_os("HOME") {
            let h = PathBuf::from(h);
            roots.push(h.join(".fonts"));
            roots.push(h.join(".local/share/fonts"));
            roots.push(h.join("Library/Fonts"));
        }
        let mut map = HashMap::new();
        fn walk(d: &Path, depth: u32, map: &mut HashMap<String, PathBuf>) {
            if depth > 5 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(d) else { return };
            for e in entries.flatten() {
                // The kind comes with the entry; only links need a look.
                let Ok(kind) = e.file_type() else { continue };
                if kind.is_dir() || kind.is_symlink() && e.path().is_dir() {
                    walk(&e.path(), depth + 1, map);
                } else if let Some(n) = e.file_name().to_str() {
                    let l = n.to_lowercase();
                    if l.ends_with(".ttf") || l.ends_with(".otf") || l.ends_with(".ttc") || l.ends_with(".otc") {
                        map.entry(l).or_insert_with(|| e.path());
                    }
                }
            }
        }
        for r in roots {
            walk(&r, 0, &mut map);
        }
        map
    })
}

/// A system font covering a CJK collection (serif or sans), picking the
/// matching face of a collection.
pub fn load_cjk(cjk: Cjk, serif: bool) -> Option<Arc<FontProgram>> {
    load_cjk_style(cjk, serif, false)
}

/// The same; `bold` looks for the bold files only.
pub fn load_cjk_style(cjk: Cjk, serif: bool, bold: bool) -> Option<Arc<FontProgram>> {
    type CjkCache = Mutex<HashMap<(Cjk, bool, bool), Option<Arc<FontProgram>>>>;
    static C: OnceLock<CjkCache> = OnceLock::new();
    let cache = C.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(&(cjk, serif, bold)) {
        return v.clone();
    }
    let mut found = None;
    if let Some(p) = std::env::var("MUCRAFT_CJK_FONT").ok().filter(|_| !bold) {
        if let Ok(d) = FontData::open(Path::new(&p)) {
            found = FontProgram::from_file_bytes(d).map(Arc::new);
        }
    }
    let index = font_index();
    for name in cjk.files(serif) {
        if found.is_some() {
            break;
        }
        let mut name = name.to_lowercase();
        if bold {
            // The sans or serif one, not a file of the other kind.
            if !name.contains("-regular") || name.contains("serif") != serif {
                continue;
            }
            name = name.replace("-regular", "-bold");
        }
        let Some(path) = index.get(&name) else { continue };
        let Ok(data) = FontData::open(path) else { continue };
        let faces = if data.get(0..4) == Some(b"ttcf") { u32::from_be_bytes(data[8..12].try_into().unwrap()).min(64) } else { 1 };
        let mut first = None;
        for i in 0..faces {
            let Ok(p) = SfntFont::parse(data.clone(), i) else { continue };
            let fam = p.family_name().unwrap_or_default();
            if faces == 1 || cjk.tags().iter().any(|t| fam.contains(t)) {
                found = FontProgram::of_sfnt(p).map(Arc::new);
                if found.is_some() {
                    break;
                }
                continue;
            }
            first.get_or_insert(p);
        }
        if found.is_none() {
            found = first.and_then(FontProgram::of_sfnt).map(Arc::new);
        }
    }
    cache.lock().unwrap().insert((cjk, serif, bold), found.clone());
    found
}

/// Vertical presentation forms of punctuation for vertical writing.
pub fn vertical_form(c: char) -> Option<char> {
    Some(match c {
        '、' => '︑',
        '。' => '︒',
        '，' => '︐',
        '：' => '︓',
        '；' => '︔',
        '！' => '︕',
        '？' => '︖',
        '…' => '︙',
        '‥' => '︰',
        'ー' | '－' | '—' | '―' => '︱',
        '（' => '︵',
        '）' => '︶',
        '｛' => '︷',
        '｝' => '︸',
        '〔' => '︹',
        '〕' => '︺',
        '【' => '︻',
        '】' => '︼',
        '《' => '︽',
        '》' => '︾',
        '〈' => '︿',
        '〉' => '﹀',
        '「' => '﹁',
        '」' => '﹂',
        '『' => '﹃',
        '』' => '﹄',
        '［' => '﹇',
        '］' => '﹈',
        '～' | '〜' => '⌇',
        _ => return None,
    })
}

/// The ordinary form of a vertical presentation form (for text).
pub fn horizontal_form(c: char) -> Option<char> {
    const PAIRS: &[(char, char)] = &[
        ('︑', '、'), ('︒', '。'), ('︐', '，'), ('︓', '：'), ('︔', '；'), ('︕', '！'), ('︖', '？'), ('︙', '…'), ('︰', '‥'), ('︱', 'ー'), ('︲', '–'),
        ('︵', '（'), ('︶', '）'), ('︷', '｛'), ('︸', '｝'), ('︹', '〔'), ('︺', '〕'), ('︻', '【'), ('︼', '】'), ('︽', '《'), ('︾', '》'),
        ('︿', '〈'), ('﹀', '〉'), ('﹁', '「'), ('﹂', '」'), ('﹃', '『'), ('﹄', '』'), ('﹇', '［'), ('﹈', '］'), ('︳', '＿'), ('︴', '＿'),
    ];
    PAIRS.iter().find(|p| p.0 == c).map(|p| p.1)
}
