#![no_main]
mod common;
use mucraft::font::{afm, cff::CffFont, cmap::CMap, outline::OutlineSink, sfnt::SfntFont, shape::Shaper, type1::Type1Font, vary, woff};

struct Null;

impl OutlineSink for Null {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}

fn sfnt(d: Vec<u8>) {
    let places = [[0.3, 700.0], [1.0, 150.0]];
    for [n, weight] in places {
        if let Some(p) = vary::place(&d, &|t| Some(if t == b"wght" { weight } else { n * 100.0 })) {
            if let Some(f) = vary::fix(&d, &p, weight as u16) {
                let regions = f.regions;
                if let Ok(mut f) = SfntFont::parse(f.data.into(), 0) {
                    f.regions = regions;
                    read(&f);
                }
            }
        }
    }
    if let Ok(f) = SfntFont::parse(d.into(), 0) {
        read(&f);
    }
}

fn read(f: &SfntFont) {
    for g in 0..f.num_glyphs().min(60) {
        f.glyph_outline(g, &mut Null);
        f.advance_width(g);
        f.glyph_name(g);
    }
    let text: Vec<char> = "Affi\u{301} \u{631}\u{628} \u{915}\u{94D}\u{937}\u{93F} \u{E01}\u{E34}".chars().collect();
    let glyph = |c: char| f.lookup_unicode(c as u32).unwrap_or(0) as u32;
    Shaper::default().shape(f, &glyph, &text, false, *b"    ", &[]);
    f.family_name();
}

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let Some((what, data)) = common::split(data) else { return };
    match what % 6 {
        0 => sfnt(data.to_vec()),
        1 => {
            if let Ok(f) = CffFont::parse(data.to_vec().into()) {
                for g in 0..f.num_glyphs().min(60) {
                    f.glyph_outline(g, &mut Null);
                    f.advance_width(g);
                    f.glyph_name(g);
                }
                f.encoding();
            }
        }
        2 => {
            if let Ok(f) = Type1Font::parse(data) {
                for n in f.glyph_names().iter().take(60) {
                    f.glyph_outline(n, &mut Null);
                    f.advance_width(n);
                }
            }
        }
        3 => {
            if let Ok(m) = CMap::parse(data, &|_| None) {
                for i in 0..64u8 {
                    let (code, len) = m.next_code(&[i * 4, i, 0x41, 0x80]);
                    m.code_to_cid(code, len);
                    m.code_to_unicode(code, len);
                }
            }
        }
        4 => {
            if let Some(d) = woff::unpack(data) {
                sfnt(d);
            }
        }
        _ => drop(afm::parse_afm(&String::from_utf8_lossy(data))),
    }
});
