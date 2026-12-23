//! Drawn pages as image files.

use crate::codec::jpeg::encode::{encode as encode_jpeg, EncodeOptions};
use crate::codec::png::{encode_png, encode_rows};
use crate::codec::webp;
use crate::error::{Error, Result};
use crate::raster::pixmap::Pixmap;
use std::borrow::Cow;

/// How hard PNG is compressed when nobody says.
pub const LEVEL: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Png,
    Ppm,
    Pgm,
    Pbm,
    Pam,
    Jpeg(EncodeOptions),
    Webp(webp::EncodeOptions),
}

/// Which colours a page keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Colors {
    /// All; images of gray pages hold gray where the format can.
    #[default]
    Rgb,
    Gray,
    /// Black and white, shades as patterns of dots.
    Mono,
}

impl Format {
    pub fn of(name: &str) -> Option<Format> {
        Some(match name {
            "png" => Format::Png,
            "ppm" | "pnm" => Format::Ppm,
            "pgm" => Format::Pgm,
            "pbm" => Format::Pbm,
            "pam" => Format::Pam,
            "jpg" | "jpeg" => Format::Jpeg(EncodeOptions::default()),
            "webp" => Format::Webp(webp::EncodeOptions::default()),
            _ => return None,
        })
    }
}

fn rgb(p: &Pixmap) -> Cow<'_, [u8]> {
    if p.n == 3 { Cow::Borrowed(&p.data) } else { Cow::Owned(p.to_rgb()) }
}

/// The pixels as gray, if none of them has a colour.
fn plain_gray(p: &Pixmap) -> Option<Vec<u8>> {
    if p.n != 3 || p.alpha {
        return None;
    }
    let colored = |b: &[u8]| b.as_chunks::<3>().0.iter().fold(0, |v, [r, g, b]| v | (r ^ g) | (g ^ b)) != 0;
    if p.data.chunks(3 * 4096).any(colored) {
        return None;
    }
    Some(p.data.as_chunks::<3>().0.iter().map(|c| c[0]).collect())
}

/// The colours of pixels that have no more than 256, and which of them each
/// pixel has, in as few bits as will do.
fn few_colors(d: &[u8], w: usize) -> Option<(Vec<u8>, u8, Vec<u8>)> {
    let mut colors: Vec<u8> = Vec::new();
    // Where a colour is looked for first: its number plus one.
    let mut table = [0u16; 1024];
    let mut find = |c: [u8; 3]| -> Option<u8> {
        let v = u32::from_be_bytes([0, c[0], c[1], c[2]]);
        let mut at = (v.wrapping_mul(0x9E37_79B1) >> 22) as usize;
        loop {
            let n = table[at];
            if n == 0 {
                if colors.len() == 768 {
                    return None;
                }
                colors.extend_from_slice(&c);
                table[at] = (colors.len() / 3) as u16;
                return Some((colors.len() / 3 - 1) as u8);
            }
            let k = (n as usize - 1) * 3;
            if colors[k..k + 3] == c {
                return Some((n - 1) as u8);
            }
            at = (at + 1) & 1023;
        }
    };
    let mut out = Vec::with_capacity(d.len() / 3);
    let (mut last, mut number) = ([0u8; 3], None);
    for c in d.as_chunks::<3>().0 {
        if *c != last || number.is_none() {
            (last, number) = (*c, Some(find(*c)?));
        }
        out.push(number?);
    }
    let bits = match colors.len() / 3 {
        0..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => return Some((colors, 8, out)),
    };
    let per = 8 / bits;
    let mut packed = Vec::with_capacity(out.len() / per + out.len() / w.max(1) + 1);
    for r in out.chunks(w.max(1)) {
        packed.extend(r.chunks(per).map(|c| c.iter().enumerate().fold(0, |v, (i, b)| v | b << (8 - bits * (i + 1)))));
    }
    Some((colors, bits as u8, packed))
}

/// Rows of bits, black being 1: what a dot is too dark or too light goes to
/// those beside and below it (Floyd and Steinberg).
fn dots(gray: &[u8], w: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(gray.len() / 8 + gray.len() / w.max(1) + 1);
    let mut carried = vec![0i32; w + 2];
    for row in gray.chunks_exact(w.max(1)) {
        let mut next = vec![0i32; w + 2];
        let (mut right, mut bits) = (0, 0u8);
        for (x, &g) in row.iter().enumerate() {
            let v = g as i32 * 16 + carried[x + 1] + right;
            let white = v >= 128 * 16;
            let off = (v - if white { 255 * 16 } else { 0 }) / 16;
            right = off * 7;
            next[x] += off * 3;
            next[x + 1] += off * 5;
            next[x + 2] += off;
            bits = bits << 1 | !white as u8;
            if x % 8 == 7 {
                out.push(bits);
            }
        }
        if w % 8 != 0 {
            out.push(bits << (8 - w % 8));
        }
        carried = next;
    }
    out
}

/// A page as a file in two parts: a head, and the pixels where the format
/// has them as they are in memory. Large pages are not copied then.
pub fn parts(p: &Pixmap, format: Format, colors: Colors, level: u8) -> Result<(Vec<u8>, &[u8])> {
    Ok(match format {
        Format::Ppm if colors == Colors::Rgb && p.n == 3 => (format!("P6\n{} {}\n255\n", p.w, p.h).into_bytes(), &p.data),
        _ => (encode(p, format, colors, level)?, &[]),
    })
}

/// A page as a file; `level` (0 to 9) is how hard PNG is compressed.
pub fn encode(p: &Pixmap, format: Format, colors: Colors, level: u8) -> Result<Vec<u8>> {
    let (w, h) = (p.w as u32, p.h as u32);
    let with = |head: String, d: &[u8]| {
        let mut v = head.into_bytes();
        v.extend_from_slice(d);
        v
    };
    let colors = match format {
        Format::Pbm => Colors::Mono,
        Format::Pgm if colors == Colors::Rgb => Colors::Gray,
        _ => colors,
    };
    if colors == Colors::Mono {
        let bits = dots(&p.to_gray(), p.w as usize);
        return Ok(match format {
            Format::Png => encode_rows(w, h, 1, 0, None, &bits.iter().map(|b| !b).collect::<Vec<u8>>(), level),
            Format::Jpeg(o) => jpeg(w, h, 1, &shades(&bits, p.w as usize), &o)?,
            Format::Webp(o) => webp(w, h, 3, &shades(&bits, p.w as usize).iter().flat_map(|v| [*v; 3]).collect::<Vec<u8>>(), &webp::EncodeOptions { lossless: true, ..o })?,
            _ => with(format!("P4\n{w} {h}\n"), &bits),
        });
    }
    Ok(match format {
        Format::Jpeg(o) => match if colors == Colors::Gray { Some(p.to_gray()) } else { plain_gray(p) } {
            Some(g) => jpeg(w, h, 1, &g, &o)?,
            None => jpeg(w, h, 3, &rgb(p), &o)?,
        },
        Format::Webp(o) if p.alpha && colors == Colors::Rgb => webp(w, h, 4, &p.to_rgba(), &o)?,
        Format::Webp(o) if colors == Colors::Gray => webp(w, h, 3, &p.to_gray().iter().flat_map(|v| [*v; 3]).collect::<Vec<u8>>(), &o)?,
        Format::Webp(o) => webp(w, h, 3, &rgb(p), &o)?,
        Format::Png if p.alpha && colors == Colors::Rgb => encode_png(w, h, 4, &p.to_rgba(), level),
        Format::Png => match if colors == Colors::Gray { Some(p.to_gray()) } else { plain_gray(p) } {
            Some(g) => encode_png(w, h, 1, &g, level),
            None => {
                let d = rgb(p);
                match few_colors(&d, p.w as usize) {
                    Some((colors, bits, rows)) => encode_rows(w, h, bits, 3, Some(&colors), &rows, level),
                    None => encode_png(w, h, 3, &d, level),
                }
            }
        },
        Format::Pam => with(format!("P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"), &p.to_rgba()),
        _ if colors == Colors::Gray => with(format!("P5\n{w} {h}\n255\n"), &p.to_gray()),
        _ => with(format!("P6\n{w} {h}\n255\n"), &rgb(p)),
    })
}

/// Rows of bits as bytes, black being 0.
fn shades(bits: &[u8], w: usize) -> Vec<u8> {
    bits.chunks(w.div_ceil(8).max(1)).flat_map(|r| (0..w).map(|x| if r[x / 8] >> (7 - x % 8) & 1 == 1 { 0 } else { 255 })).collect()
}

fn webp(w: u32, h: u32, n: usize, px: &[u8], o: &webp::EncodeOptions) -> Result<Vec<u8>> {
    webp::encode(w as usize, h as usize, n, px, o).ok_or_else(|| Error::Other(format!("WebP files have from 1 to {} pixels each way", webp::LARGEST)))
}

fn jpeg(w: u32, h: u32, n: usize, px: &[u8], o: &EncodeOptions) -> Result<Vec<u8>> {
    encode_jpeg(w as usize, h as usize, n, px, o).map_err(|e| Error::Other(e.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::png::decode_png;
    use crate::geom::IRect;

    #[test]
    fn colours_that_are_there() {
        let mut p = Pixmap::filled(IRect::new(0, 0, 20, 4), 3, false, 200);
        let png = |p: &Pixmap, c| decode_png(&encode(p, Format::Png, c, 6).unwrap()).unwrap();
        assert_eq!((png(&p, Colors::Rgb).channels, png(&p, Colors::Rgb).data[5]), (1, 200));
        p.data[7] = 10;
        p.data[33] = 11;
        let file = encode(&p, Format::Png, Colors::Rgb, 6).unwrap();
        let back = decode_png(&file).unwrap();
        assert_eq!((&file[24..26], back.channels, &back.data), (&[2, 3][..], 3, &p.data));
        assert_eq!(png(&p, Colors::Gray).channels, 1);
        // About as many white dots as it is light.
        let dots = png(&p, Colors::Mono);
        let white = dots.data.iter().filter(|v| **v == 255).count();
        assert!((55..=70).contains(&white), "{white} of 80");
        assert!(encode(&p, Format::Pbm, Colors::Rgb, 0).unwrap().starts_with(b"P4\n20 4\n"));
        assert_eq!(encode(&p, Format::Pgm, Colors::Rgb, 0).unwrap().len(), 12 + 80);
    }
}
