//! Pocket Word of Windows CE: fonts, then paragraphs whose text has codes
//! for the changes of its characters.

use super::super::escher::u16_at;
use super::super::package::Package;
use super::super::word::{Chars, Para, Section, Word};
use crate::util::codepage;

pub const HEAD: &[u8] = b"{\\pwi";
/// What comes before the text of a paragraph, and how far.
const MARK: &[u8] = b"\xFF\xFF\x22\0";
const TEXT_AT: usize = 18;

pub fn read(d: &[u8]) -> Package {
    let mut fonts = Vec::new();
    for f in d.get(0x24..).unwrap_or(&[]).chunks_exact(80).take(u16_at(d, 0x18) as usize) {
        let name: Vec<u16> = f[16..].chunks_exact(2).map(|c| u16_at(c, 0)).take_while(|c| *c != 0).collect();
        if name.is_empty() || u16_at(f, 0) as usize != fonts.len() + 1 {
            break;
        }
        fonts.push(String::from_utf16_lossy(&name));
    }
    let mut w = Word::new();
    let mut c = Chars { font: fonts.first().cloned().unwrap_or_else(|| "Tahoma".into()), size: 10.0, ..Chars::default() };
    let mut p = 0;
    while let Some(n) = d.get(p..).and_then(|r| r.windows(MARK.len()).position(|w| w == MARK)) {
        p += n + TEXT_AT;
        let mut done = false;
        while p < d.len() && !done {
            let v = u16_at(d, p + 1);
            match d[p] {
                0x20..=0x7F => {
                    let n = d[p..].iter().position(|b| !(0x20..0x80).contains(b)).unwrap_or(d.len() - p);
                    w.text(&c, std::str::from_utf8(&d[p..p + n]).unwrap_or(""));
                    p += n;
                    continue;
                }
                b'\n' => w.break_to("textWrapping"),
                // Characters beyond ASCII.
                0xC1 => {
                    w.text(&c, &codepage::decode(1252, d.get(p + 1..p + 2).unwrap_or(&[])));
                    p += 1;
                }
                0xC4 => {
                    match d.get(p + 1) {
                        Some(0) => done = true,
                        Some(4) => w.text(&c, "\t"),
                        _ => {}
                    }
                    p += 1;
                }
                code @ 0xE5..=0xEF => {
                    match code {
                        0xE5 => {
                            if let Some(f) = fonts.get((v as usize).wrapping_sub(1)) {
                                c.font = f.clone();
                            }
                        }
                        0xE6 if (4..=144).contains(&v) => c.size = v as f32,
                        0xE7 => {
                            const COLORS: [[u8; 3]; 16] = [
                                [0, 0, 0], [128, 128, 128], [192, 192, 192], [255, 255, 255], [255, 0, 0], [0, 255, 0], [0, 0, 255], [0, 255, 255], //
                                [255, 0, 255], [255, 255, 0], [128, 0, 0], [0, 128, 0], [0, 0, 128], [0, 128, 128], [128, 0, 128], [128, 128, 0],
                            ];
                            c.color = COLORS.get(v as usize).copied().filter(|_| v != 3);
                        }
                        0xE8 => c.bold = v >= 6,
                        0xE9 => c.italic = v != 0,
                        0xEA => c.underline = if v != 0 { "single" } else { "" },
                        0xEB => c.strike = v != 0,
                        0xEC => c.back = (v != 0).then_some([255, 255, 0]),
                        _ => {}
                    }
                    p += 2;
                }
                _ => {}
            }
            p += 1;
        }
        w.para(&Para::default(), &c);
    }
    w.finish(&Section { width: 595.3, height: 841.9, ..Section::default() })
}
