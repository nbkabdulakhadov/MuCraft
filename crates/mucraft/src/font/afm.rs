//! Adobe Font Metrics (AFM) parser (Adobe Technical Note #5004).
//!
//! Only the global font metrics and the character metrics section are read;
//! kerning, composites and track kerning are skipped.

use std::collections::HashMap;

/// Metrics read from an AFM file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AfmMetrics {
    pub font_name: String,
    pub flags_fixed_pitch: bool,
    pub italic_angle: f32,
    pub ascender: f32,
    pub descender: f32,
    pub cap_height: f32,
    pub x_height: f32,
    pub font_bbox: [f32; 4],
    /// Horizontal advance (WX / W0X / W) per glyph name, in 1/1000 em.
    pub widths_by_name: HashMap<String, f32>,
    /// The font's built-in encoding: `(code, glyph name)` from the C / CH
    /// fields, in file order; unencoded glyphs (`C -1`) are left out.
    pub code_to_name: Vec<(i32, String)>,
}

fn num(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// Parses AFM text. Returns `None` when the text has neither a
/// `StartFontMetrics` header nor any character metrics. Unknown keys and
/// malformed values are ignored.
pub fn parse_afm(text: &str) -> Option<AfmMetrics> {
    let mut m = AfmMetrics::default();
    let mut header = false;
    let mut in_chars = false;
    for line in text.split(['\n', '\r']) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (key, rest) = match line.find(char::is_whitespace) {
            Some(i) => (&line[..i], line[i..].trim()),
            None => (line, ""),
        };
        if in_chars {
            if key == "EndCharMetrics" {
                in_chars = false;
            } else {
                char_metrics(line, &mut m);
            }
            continue;
        }
        match key {
            "StartFontMetrics" => header = true,
            "FontName" => m.font_name = rest.to_string(),
            "IsFixedPitch" => m.flags_fixed_pitch = rest.eq_ignore_ascii_case("true"),
            "ItalicAngle" => m.italic_angle = num(rest).unwrap_or(0.0),
            "Ascender" => m.ascender = num(rest).unwrap_or(0.0),
            "Descender" => m.descender = num(rest).unwrap_or(0.0),
            "CapHeight" => m.cap_height = num(rest).unwrap_or(0.0),
            "XHeight" => m.x_height = num(rest).unwrap_or(0.0),
            "FontBBox" => {
                let v: Vec<f32> = rest.split_whitespace().filter_map(num).collect();
                if v.len() >= 4 {
                    m.font_bbox = [v[0], v[1], v[2], v[3]];
                }
            }
            "StartCharMetrics" => in_chars = true,
            "EndFontMetrics" => break,
            _ => {}
        }
    }
    if !header && m.widths_by_name.is_empty() {
        return None;
    }
    Some(m)
}

/// Parses one `C 65 ; WX 667 ; N A ; B ... ;` line.
fn char_metrics(line: &str, m: &mut AfmMetrics) {
    let mut code: Option<i32> = None;
    let mut width: Option<f32> = None;
    let mut name: Option<&str> = None;
    for field in line.split(';') {
        let mut it = field.split_whitespace();
        let Some(key) = it.next() else { continue };
        let val = it.next();
        match key {
            "C" => code = val.and_then(|v| v.parse::<i32>().ok()),
            "CH" => {
                code = val
                    .map(|v| v.trim_start_matches('<').trim_end_matches('>'))
                    .and_then(|v| i32::from_str_radix(v, 16).ok())
            }
            "WX" | "W0X" | "W" | "W0" => {
                if width.is_none() {
                    width = val.and_then(num);
                }
            }
            "N" => name = val,
            _ => {}
        }
    }
    let Some(name) = name else { return };
    m.widths_by_name.insert(name.to_string(), width.unwrap_or(0.0));
    if let Some(c) = code.filter(|&c| c >= 0) {
        m.code_to_name.push((c, name.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nimbus_sans() {
        let path = "/usr/share/fonts/type1/urw-base35/NimbusSans-Regular.afm";
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let m = parse_afm(&text).unwrap();
        assert_eq!(m.font_name, "NimbusSans-Regular");
        assert!(!m.flags_fixed_pitch);
        assert_eq!(m.widths_by_name["A"], 667.0);
        assert_eq!(m.widths_by_name["space"], 278.0);
        assert_eq!(m.cap_height, 729.0);
        assert_eq!(m.x_height, 524.0);
        assert_eq!(m.font_bbox, [-210.0, -299.0, 1032.0, 1075.0]);
        assert!(m.code_to_name.contains(&(65, "A".to_string())));
        assert!(m.code_to_name.iter().all(|(c, _)| (0..256).contains(c)));
        assert!(m.widths_by_name.contains_key("afii10024"));
    }

    #[test]
    fn mono_and_italic() {
        let path = "/usr/share/fonts/type1/urw-base35/NimbusMonoPS-Italic.afm";
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let m = parse_afm(&text).unwrap();
        assert!(m.flags_fixed_pitch);
        assert!(m.italic_angle < 0.0);
        assert_eq!(m.widths_by_name["A"], 600.0);
    }

    #[test]
    fn synthetic() {
        let text = "StartFontMetrics 4.1\r\nFontName Foo-Bold\r\nIsFixedPitch true\r\n\
                    ItalicAngle -12.5\r\nAscender 718\r\nDescender -207\r\nFontBBox -10 -20 1000 900\r\n\
                    StartCharMetrics 3\r\nC 32 ; WX 250 ; N space ;\r\nCH <41> ; W0X 600 ; N A ; B 0 0 1 1 ;\r\n\
                    C -1 ; W 500 0 ; N Abreve ;\r\nC 66 ; N B ;\r\ngarbage line\r\nEndCharMetrics\r\n\
                    StartKernData\r\nKPX A V -80\r\nEndKernData\r\nEndFontMetrics\r\n";
        let m = parse_afm(text).unwrap();
        assert_eq!(m.font_name, "Foo-Bold");
        assert!(m.flags_fixed_pitch);
        assert_eq!(m.italic_angle, -12.5);
        assert_eq!(m.ascender, 718.0);
        assert_eq!(m.descender, -207.0);
        assert_eq!(m.font_bbox, [-10.0, -20.0, 1000.0, 900.0]);
        assert_eq!(m.widths_by_name["space"], 250.0);
        assert_eq!(m.widths_by_name["A"], 600.0);
        assert_eq!(m.widths_by_name["Abreve"], 500.0);
        assert_eq!(m.widths_by_name["B"], 0.0);
        assert_eq!(
            m.code_to_name,
            vec![(32, "space".into()), (65, "A".into()), (66, "B".into())]
        );
    }

    #[test]
    fn rejects_non_afm() {
        assert!(parse_afm("").is_none());
        assert!(parse_afm("hello world\nfoo bar").is_none());
        // Never panics on junk.
        let alphabet = b"C N WX ; 0123-.\n StartCharMetrics FontBBox x";
        let mut seed = 0x1234_5678u32;
        for _ in 0..200 {
            let s: String = (0..200)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    alphabet[seed as usize % alphabet.len()] as char
                })
                .collect();
            let _ = parse_afm(&s);
        }
    }
}
