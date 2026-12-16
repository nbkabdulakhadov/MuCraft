//! Shows the glyphs of lines of text: `shape FONT [FEATURE=N,…] < text`.
//! For comparisons with other shapers.

use mucraft::font::data::FontData;
use mucraft::font::sfnt::SfntFont;
use mucraft::font::shape::{script_of, Shaper};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("a font");
    let features: Vec<([u8; 4], u32)> = args.next().iter().flat_map(|a| a.split(',').filter_map(|f| f.split_once('=')).map(|(t, v)| (t.as_bytes().try_into().unwrap(), v.parse().unwrap())).collect::<Vec<_>>()).collect();
    let font = SfntFont::parse(FontData::open(std::path::Path::new(&path)).expect("readable"), 0).expect("a font");
    let shaper = Shaper::default();
    for l in std::io::stdin().lines() {
        let text: Vec<char> = l.unwrap().chars().collect();
        let rtl = text.iter().find_map(|c| script_of(*c)).is_some() && text.iter().any(|c| matches!(*c as u32, 0x590..=0x8FF | 0xFB1D..=0xFEFC));
        let mut g = shaper.shape(&font, &|c| font.lookup_unicode(c as u32).unwrap_or(0) as u32, &text, rtl, *b"dflt", &features);
        if rtl {
            g.reverse();
        }
        let s: Vec<String> = g.iter().filter(|g| g.gid != u32::MAX).map(|g| format!("{}@{},{},{}", g.gid, g.adv, g.dx, g.dy)).collect();
        println!("{}", s.join(" "));
    }
}
