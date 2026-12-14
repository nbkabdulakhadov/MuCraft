//! TIFF (2) and PNG (10..15) predictors for Flate/LZW (ISO 32000-1 §7.4.4.4).

use super::FilterError;

pub fn apply_predictor(
    data: &[u8],
    predictor: i32,
    colors: usize,
    bits_per_component: usize,
    columns: usize,
) -> Result<Vec<u8>, FilterError> {
    if predictor <= 1 {
        return Ok(data.to_vec());
    }
    let colors = colors.clamp(1, 32);
    let bpc = bits_per_component.clamp(1, 16);
    let columns = columns.clamp(1, 1 << 24);
    let bits_per_pixel = colors * bpc;
    let bpp = bits_per_pixel.div_ceil(8).max(1);
    let row_len = (bits_per_pixel * columns).div_ceil(8);
    if predictor == 2 {
        return Ok(tiff(data, colors, bpc, row_len));
    }
    if predictor >= 10 {
        return Ok(png(data, bpp, row_len));
    }
    Err(FilterError(format!("unknown predictor {predictor}")))
}

fn tiff(data: &[u8], colors: usize, bpc: usize, row_len: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for row in out.chunks_mut(row_len) {
        match bpc {
            8 => {
                for i in colors..row.len() {
                    row[i] = row[i].wrapping_add(row[i - colors]);
                }
            }
            16 => {
                let step = colors * 2;
                let mut i = step;
                while i + 1 < row.len() {
                    let prev = u16::from_be_bytes([row[i - step], row[i - step + 1]]);
                    let cur = u16::from_be_bytes([row[i], row[i + 1]]);
                    let v = cur.wrapping_add(prev).to_be_bytes();
                    row[i] = v[0];
                    row[i + 1] = v[1];
                    i += 2;
                }
            }
            1 | 2 | 4 => {
                let mask = (1u32 << bpc) - 1;
                let nsamples = row.len() * 8 / bpc;
                let get = |r: &[u8], k: usize| -> u32 {
                    let bit = k * bpc;
                    ((r[bit / 8] as u32) >> (8 - bpc - bit % 8)) & mask
                };
                for k in colors..nsamples {
                    let v = (get(row, k) + get(row, k - colors)) & mask;
                    let bit = k * bpc;
                    let shift = 8 - bpc - bit % 8;
                    let b = &mut row[bit / 8];
                    *b = (*b & !((mask as u8) << shift)) | ((v as u8) << shift);
                }
            }
            _ => {}
        }
    }
    out
}

fn png(data: &[u8], bpp: usize, row_len: usize) -> Vec<u8> {
    let stride = row_len + 1;
    let rows = data.len().div_ceil(stride);
    let mut out = vec![0u8; rows * row_len];
    let mut prev = vec![0u8; row_len];
    let mut written = 0;
    for r in 0..rows {
        let src = &data[r * stride..((r + 1) * stride).min(data.len())];
        if src.is_empty() {
            break;
        }
        let ftype = src[0];
        let src = &src[1..];
        let cur = &mut out[r * row_len..(r + 1) * row_len];
        let n = src.len().min(row_len);
        cur[..n].copy_from_slice(&src[..n]);
        match ftype {
            1 => {
                for i in bpp..row_len {
                    cur[i] = cur[i].wrapping_add(cur[i - bpp]);
                }
            }
            2 => {
                for i in 0..row_len {
                    cur[i] = cur[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 0..row_len {
                    let left = if i >= bpp { cur[i - bpp] as u16 } else { 0 };
                    cur[i] = cur[i].wrapping_add(((left + prev[i] as u16) / 2) as u8);
                }
            }
            4 => {
                for i in 0..row_len {
                    let a = if i >= bpp { cur[i - bpp] as i16 } else { 0 };
                    let b = prev[i] as i16;
                    let c = if i >= bpp { prev[i - bpp] as i16 } else { 0 };
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    let pred = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    cur[i] = cur[i].wrapping_add(pred as u8);
                }
            }
            _ => {}
        }
        prev.copy_from_slice(cur);
        written = (r + 1) * row_len;
    }
    out.truncate(written);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_up_and_sub() {
        // 2 rows of 3 bytes, filters: Sub, Up
        let data = [1, 1, 1, 1, 2, 0, 1, 2];
        let out = apply_predictor(&data, 12, 1, 8, 3).unwrap();
        assert_eq!(out, vec![1, 2, 3, 1, 3, 5]);
    }

    #[test]
    fn tiff_8bit() {
        let out = apply_predictor(&[10, 1, 1, 5, 5, 5], 2, 1, 8, 3).unwrap();
        assert_eq!(out, vec![10, 11, 12, 5, 10, 15]);
    }
}
