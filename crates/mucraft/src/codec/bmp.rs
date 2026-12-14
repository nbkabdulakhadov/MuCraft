//! BMP / DIB decoder: OS/2 1.x core headers, BITMAPINFOHEADER and its V2–V5
//! extensions and OS/2 2.x headers; 1, 2, 4, 8, 16, 24 and 32 bits per
//! pixel, palettes, bit-field masks (with alpha), RLE4 and RLE8, embedded
//! JPEG and PNG, bottom-up and top-down rows.

pub struct Bmp {
    pub width: u32,
    pub height: u32,
    /// 3 (RGB) or 4 (RGBA).
    pub channels: u8,
    pub data: Vec<u8>,
}

const MAX_PIXELS: u64 = 1 << 28;

fn u16le(d: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]) as u32)
}
fn u32le(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?))
}

/// Extracts a channel by mask, scaled to 8 bits.
fn channel(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    let x = (v & mask) >> shift;
    if bits >= 8 {
        (x >> (bits - 8)) as u8
    } else {
        // Replicate the bits to fill 8.
        let max = (1u32 << bits) - 1;
        ((x * 255 + max / 2) / max) as u8
    }
}

pub fn decode(d: &[u8]) -> Option<Bmp> {
    if d.len() < 26 || &d[0..2] != b"BM" {
        return None;
    }
    let pixel_off = u32le(d, 10)? as usize;
    let dib = 14;
    let hsize = u32le(d, dib)? as usize;
    let core = hsize == 12;
    let (w, h_raw, bpp, compression) = if core {
        (u16le(d, dib + 4)? as i64, u16le(d, dib + 6)? as i16 as i64, u16le(d, dib + 10)?, 0)
    } else {
        (u32le(d, dib + 4)? as i32 as i64, u32le(d, dib + 8)? as i32 as i64, u16le(d, dib + 14)?, u32le(d, dib + 16)?)
    };
    let top_down = h_raw < 0;
    let (w, h) = (w.unsigned_abs() as u32, h_raw.unsigned_abs() as u32);
    if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_PIXELS {
        return None;
    }
    // Embedded JPEG / PNG.
    if !core && (compression == 4 || compression == 5) {
        let img = d.get(pixel_off..)?;
        return if compression == 5 {
            let p = super::png::decode_png(img)?;
            let mut data = Vec::with_capacity(p.data.len());
            let ch = p.channels as usize;
            for px in p.data.chunks(ch) {
                match ch {
                    1 => data.extend_from_slice(&[px[0], px[0], px[0], 255]),
                    2 => data.extend_from_slice(&[px[0], px[0], px[0], px[1]]),
                    3 => data.extend_from_slice(&[px[0], px[1], px[2], 255]),
                    _ => data.extend_from_slice(&px[..4]),
                }
            }
            Some(Bmp { width: p.width, height: p.height, channels: 4, data })
        } else {
            let j = super::jpeg::decode(img, &super::jpeg::DecodeOptions::default()).ok()?;
            let data = match j.components {
                1 => j.data.iter().flat_map(|&g| [g, g, g]).collect(),
                _ => j.data.chunks(j.components as usize).flat_map(|c| [c[0], c[1], c[2]]).collect(),
            };
            Some(Bmp { width: j.width, height: j.height, channels: 3, data })
        };
    }
    // Masks: in the V2+ header, or after a 40-byte one for BI_BITFIELDS.
    let mut masks = match bpp {
        16 => [0x7C00, 0x03E0, 0x001F, 0],
        32 => [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0],
        _ => [0; 4],
    };
    let mut palette_at = dib + hsize;
    if !core && (compression == 3 || compression == 6) {
        if hsize >= 52 {
            masks = [u32le(d, dib + 40)?, u32le(d, dib + 44)?, u32le(d, dib + 48)?, if hsize >= 56 { u32le(d, dib + 52)? } else { 0 }];
        } else {
            let n = if compression == 6 { 4 } else { 3 };
            for k in 0..n {
                masks[k] = u32le(d, dib + hsize + 4 * k)?;
            }
            palette_at += 4 * n;
        }
    } else if !core && hsize >= 56 && (bpp == 32 || bpp == 16) {
        // A V3+ header may declare an alpha mask for BI_RGB data too.
        let a = u32le(d, dib + 52)?;
        if a != 0 && compression == 0 {
            masks[3] = a;
        }
    }
    // Palette.
    let palette: Vec<[u8; 3]> = if bpp <= 8 {
        let entry = if core { 3 } else { 4 };
        let used = if core { 0 } else { u32le(d, dib + 32)? as usize };
        let n = if used == 0 || used > 256 { 1usize << bpp } else { used };
        (0..n).map(|k| {
            let o = palette_at + k * entry;
            d.get(o..o + 3).map(|c| [c[2], c[1], c[0]]).unwrap_or([0, 0, 0])
        }).collect()
    } else {
        Vec::new()
    };
    let has_alpha = masks[3] != 0;
    let ch = if has_alpha { 4usize } else { 3 };
    let mut out = vec![0u8; (w * h) as usize * ch];
    let row_of = |y: u32| if top_down { y } else { h - 1 - y };
    let put = |out: &mut Vec<u8>, x: u32, y: u32, rgba: [u8; 4]| {
        if x < w && y < h {
            let o = ((row_of(y) * w + x) as usize) * ch;
            out[o..o + ch].copy_from_slice(&rgba[..ch]);
        }
    };
    let pal = |i: usize| -> [u8; 4] {
        let c = palette.get(i).copied().unwrap_or([0, 0, 0]);
        [c[0], c[1], c[2], 255]
    };
    let src = d.get(pixel_off..).unwrap_or(&[]);
    match (compression, bpp) {
        (1, 8) | (2, 4) => {
            // RLE: y counts rows from the bottom (the stored first row).
            let four = bpp == 4;
            let (mut x, mut y) = (0u32, 0u32);
            let mut i = 0;
            while i + 1 < src.len() && y < h {
                let (n, v) = (src[i] as u32, src[i + 1]);
                i += 2;
                if n > 0 {
                    for k in 0..n {
                        let idx = if four { if k % 2 == 0 { v >> 4 } else { v & 15 } } else { v };
                        put(&mut out, x, y, pal(idx as usize));
                        x += 1;
                    }
                    continue;
                }
                match v {
                    0 => {
                        x = 0;
                        y += 1;
                    }
                    1 => break,
                    2 => {
                        if i + 1 >= src.len() {
                            break;
                        }
                        x += src[i] as u32;
                        y += src[i + 1] as u32;
                        i += 2;
                    }
                    count => {
                        let count = count as u32;
                        let bytes = if four { count.div_ceil(2) } else { count } as usize;
                        for k in 0..count {
                            let b = *src.get(i + if four { (k / 2) as usize } else { k as usize }).unwrap_or(&0);
                            let idx = if four { if k % 2 == 0 { b >> 4 } else { b & 15 } } else { b };
                            put(&mut out, x, y, pal(idx as usize));
                            x += 1;
                        }
                        i += bytes + (bytes & 1);
                    }
                }
            }
        }
        (0 | 3 | 6, _) => {
            let stride = ((w as usize * bpp as usize + 31) / 32) * 4;
            for y in 0..h {
                let row = src.get(y as usize * stride..(y as usize + 1) * stride).unwrap_or(&[]);
                for x in 0..w {
                    let px = match bpp {
                        1 | 2 | 4 | 8 => {
                            let bit = x as usize * bpp as usize;
                            let b = *row.get(bit / 8).unwrap_or(&0);
                            let idx = (b >> (8 - bpp as usize - bit % 8)) & ((1u16 << bpp) - 1) as u8;
                            pal(idx as usize)
                        }
                        16 => {
                            let v = u16le(row, x as usize * 2).unwrap_or(0);
                            [channel(v, masks[0]), channel(v, masks[1]), channel(v, masks[2]), if has_alpha { channel(v, masks[3]) } else { 255 }]
                        }
                        24 => {
                            let o = x as usize * 3;
                            match row.get(o..o + 3) {
                                Some(c) => [c[2], c[1], c[0], 255],
                                None => [0, 0, 0, 255],
                            }
                        }
                        32 => {
                            let v = u32le(row, x as usize * 4).unwrap_or(0);
                            [channel(v, masks[0]), channel(v, masks[1]), channel(v, masks[2]), if has_alpha { channel(v, masks[3]) } else { 255 }]
                        }
                        _ => return None,
                    };
                    put(&mut out, x, y, px);
                }
            }
        }
        _ => return None,
    }
    Some(Bmp { width: w, height: h, channels: ch as u8, data: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bmp(hsize: u32, w: i32, h: i32, bpp: u16, comp: u32, extra: &[u8], pixels: &[u8]) -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&hsize.to_le_bytes());
        dib.extend_from_slice(&w.to_le_bytes());
        dib.extend_from_slice(&h.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&bpp.to_le_bytes());
        dib.extend_from_slice(&comp.to_le_bytes());
        dib.resize(hsize as usize, 0);
        let off = 14 + dib.len() + extra.len();
        let mut d = b"BM".to_vec();
        d.extend_from_slice(&((off + pixels.len()) as u32).to_le_bytes());
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&(off as u32).to_le_bytes());
        d.extend(dib);
        d.extend_from_slice(extra);
        d.extend_from_slice(pixels);
        d
    }

    #[test]
    fn depths_and_compression() {
        // 24-bit, bottom-up, 2x2 with row padding.
        let px = [0, 0, 255, 0, 255, 0, 0, 0, /* row 2 */ 255, 0, 0, 255, 255, 255, 0, 0];
        let b = decode(&bmp(40, 2, 2, 24, 0, &[], &px)).unwrap();
        assert_eq!(&b.data[..6], &[0, 0, 255, 255, 255, 255]); // top row = stored last
        assert_eq!(&b.data[6..], &[255, 0, 0, 0, 255, 0]);
        // 1-bit palette, top-down.
        let pal = [0, 0, 0, 0, 255, 255, 255, 0];
        let b = decode(&bmp(40, 3, -1, 1, 0, &pal, &[0b1010_0000, 0, 0, 0])).unwrap();
        assert_eq!(b.data, vec![255, 255, 255, 0, 0, 0, 255, 255, 255]);
        // 32-bit bit fields with alpha (BI_ALPHABITFIELDS-style masks).
        let masks: Vec<u8> = [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000].iter().flat_map(|m| m.to_le_bytes()).collect();
        let b = decode(&bmp(40, 1, 1, 32, 6, &masks, &[1, 2, 3, 128])).unwrap();
        assert_eq!((b.channels, b.data.clone()), (4, vec![3, 2, 1, 128]));
        // 16-bit 5-6-5.
        let masks: Vec<u8> = [0xF800u32, 0x07E0, 0x001F].iter().flat_map(|m| m.to_le_bytes()).collect();
        let b = decode(&bmp(40, 1, 1, 16, 3, &masks, &[0x1F, 0xF8, 0, 0])).unwrap();
        assert_eq!(b.data, vec![255, 0, 255]);
        // RLE8: a run of 3, end of line, two runs of 1, end of bitmap.
        let pal: Vec<u8> = [[0u8, 0, 0, 0], [0, 0, 255, 0], [0, 255, 0, 0]].concat();
        let rle = [3, 1, 0, 0, 1, 2, 1, 1, 0, 1];
        let b = decode(&bmp(40, 3, 2, 8, 1, &pal, &rle)).unwrap();
        // Bottom row (stored first): red red red; top: green red black.
        assert_eq!(&b.data[9..], &[255, 0, 0, 255, 0, 0, 255, 0, 0]);
        assert_eq!(&b.data[..9], &[0, 255, 0, 255, 0, 0, 0, 0, 0]);
        // OS/2 core header with a 3-byte palette, 4-bit.
        let mut core = Vec::new();
        core.extend_from_slice(&12u32.to_le_bytes());
        core.extend_from_slice(&1u16.to_le_bytes());
        core.extend_from_slice(&1u16.to_le_bytes());
        core.extend_from_slice(&1u16.to_le_bytes());
        core.extend_from_slice(&4u16.to_le_bytes());
        let mut pal3 = vec![0u8; 16 * 3];
        pal3[3..6].copy_from_slice(&[10, 20, 30]);
        let off = 14 + core.len() + pal3.len();
        let mut d = b"BM".to_vec();
        d.extend_from_slice(&0u32.to_le_bytes());
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&(off as u32).to_le_bytes());
        d.extend(core);
        d.extend(pal3);
        d.extend_from_slice(&[0x10, 0, 0, 0]);
        assert_eq!(decode(&d).unwrap().data, vec![30, 20, 10]);
    }
}
