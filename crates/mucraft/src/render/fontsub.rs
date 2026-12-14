//! Substitutes for non-embedded fonts, loaded at runtime from the system
//! font directories (no fonts are bundled, keeping MuCraft MIT-clean).

use super::font::FontProgram;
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
            2 => vec!["NimbusSans-Italic.t1", "NimbusSans-Italic.otf", "n019023l.pfb", "LiberationSans-Italic.ttf", "DejaVuSans-Oblique.ttf", "ariali.ttf"],
            _ => vec!["NimbusSans-BoldItalic.t1", "NimbusSans-BoldItalic.otf", "n019024l.pfb", "LiberationSans-BoldItalic.ttf", "DejaVuSans-BoldOblique.ttf", "arialbi.ttf"],
        },
        Family::Serif => match style {
            0 => vec!["NimbusRoman-Regular.t1", "NimbusRoman-Regular.otf", "n021003l.pfb", "LiberationSerif-Regular.ttf", "DejaVuSerif.ttf", "times.ttf"],
            1 => vec!["NimbusRoman-Bold.t1", "NimbusRoman-Bold.otf", "n021004l.pfb", "LiberationSerif-Bold.ttf", "DejaVuSerif-Bold.ttf", "timesbd.ttf"],
            2 => vec!["NimbusRoman-Italic.t1", "NimbusRoman-Italic.otf", "n021023l.pfb", "LiberationSerif-Italic.ttf", "DejaVuSerif-Italic.ttf", "timesi.ttf"],
            _ => vec!["NimbusRoman-BoldItalic.t1", "NimbusRoman-BoldItalic.otf", "n021024l.pfb", "LiberationSerif-BoldItalic.ttf", "DejaVuSerif-BoldItalic.ttf", "timesbi.ttf"],
        },
        Family::Mono => match style {
            0 => vec!["NimbusMonoPS-Regular.t1", "NimbusMonoPS-Regular.otf", "n022003l.pfb", "LiberationMono-Regular.ttf", "DejaVuSansMono.ttf", "cour.ttf"],
            1 => vec!["NimbusMonoPS-Bold.t1", "NimbusMonoPS-Bold.otf", "n022004l.pfb", "LiberationMono-Bold.ttf", "DejaVuSansMono-Bold.ttf", "courbd.ttf"],
            2 => vec!["NimbusMonoPS-Italic.t1", "NimbusMonoPS-Italic.otf", "n022023l.pfb", "LiberationMono-Italic.ttf", "DejaVuSansMono-Oblique.ttf", "couri.ttf"],
            _ => vec!["NimbusMonoPS-BoldItalic.t1", "NimbusMonoPS-BoldItalic.otf", "n022024l.pfb", "LiberationMono-BoldItalic.ttf", "DejaVuSansMono-BoldOblique.ttf", "courbi.ttf"],
        },
        Family::Symbol => vec!["StandardSymbolsPS.t1", "StandardSymbolsPS.otf", "s050000l.pfb", "symbol.ttf"],
        Family::Dingbats => vec!["D050000L.t1", "D050000L.otf", "d050000l.pfb"],
    }
}

fn find_file(name: &str) -> Option<PathBuf> {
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
            if let Ok(data) = std::fs::read(&path) {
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
        for cand in ["DejaVuSans.ttf", "LiberationSans-Regular.ttf", "NotoSans-Regular.ttf", "FreeSans.ttf", "arial.ttf"] {
            if let Some(path) = find_file(cand) {
                if let Ok(data) = std::fs::read(path) {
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
