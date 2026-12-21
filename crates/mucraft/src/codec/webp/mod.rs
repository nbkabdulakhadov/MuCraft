//! WebP images: lossy and lossless ones, opacity, animations.

mod encode_lossless;
mod encode_lossy;
mod lossless;
mod lossy;
mod tables;

pub struct WebP {
    pub width: u32,
    pub height: u32,
    /// 3 for RGB, 4 with opacity.
    pub channels: u8,
    /// The frames, each as large as the whole.
    pub frames: Vec<Vec<u8>>,
}

pub fn is_webp(d: &[u8]) -> bool {
    d.starts_with(b"RIFF") && d.get(8..12) == Some(b"WEBP")
}

/// Pixels of at most this many frames together.
const MOST: usize = 1 << 30;

/// The most pixels that a file has each way.
pub const LARGEST: usize = 16383;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeOptions {
    /// 0 to 100.
    pub quality: u8,
    /// Every pixel as it is.
    pub lossless: bool,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        EncodeOptions { quality: 80, lossless: false }
    }
}

/// Encodes RGB pixels, or with `n` of 4 those with opacity.
pub fn encode(w: usize, h: usize, n: usize, px: &[u8], o: &EncodeOptions) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || w > LARGEST || h > LARGEST || !matches!(n, 3 | 4) || px.len() < w * h * n {
        return None;
    }
    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    let mut chunk = |name: &[u8; 4], d: &[u8]| {
        out.extend(name);
        out.extend((d.len() as u32).to_le_bytes());
        out.extend(d);
        out.resize(out.len().next_multiple_of(2), 0);
    };
    let clear = n == 4 && px[..w * h * 4].iter().skip(3).step_by(4).any(|a| *a < 255);
    if o.lossless {
        let p: Vec<u32> = px[..w * h * n].chunks_exact(n).map(|c| u32::from_be_bytes([if n == 4 { c[3] } else { 255 }, c[0], c[1], c[2]])).collect();
        chunk(b"VP8L", &encode_lossless::encode(w, h, &p, clear));
    } else {
        if clear {
            // The size once more, saying that there is opacity.
            let side = |n: usize| (n as u32 - 1).to_le_bytes();
            let ([a, b, c, _], [d, e, f, _]) = (side(w), side(h));
            chunk(b"VP8X", &[16, 0, 0, 0, a, b, c, d, e, f]);
            let a: Vec<u8> = px[..w * h * 4].iter().skip(3).step_by(4).copied().collect();
            let mut d = vec![1];
            d.extend(encode_lossless::opacity(w, &a));
            chunk(b"ALPH", &d);
        }
        chunk(b"VP8 ", &encode_lossy::encode(w, h, n, px, o.quality));
    }
    let size = out.len() as u32 - 8;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

/// The chunks of a file or of a frame.
fn chunks(d: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let head = d.get(at..at + 8)?;
        let n = u32::from_le_bytes(head[4..].try_into().ok()?) as usize;
        let body = &d[at + 8..(at + 8).saturating_add(n).min(d.len())];
        at = at.saturating_add(8).saturating_add(n).saturating_add(n & 1);
        Some((&head[..4], body))
    })
}

fn u24(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*d.get(at)?, *d.get(at + 1)?, *d.get(at + 2)?, 0]))
}

/// Width and height, from the header.
pub fn size(d: &[u8]) -> Option<(u32, u32)> {
    let (kind, body) = chunks(d.get(12..)?).next()?;
    match kind {
        b"VP8X" => Some((u24(body, 4)? + 1, u24(body, 7)? + 1)),
        b"VP8L" => lossless::size(body).map(|s| (s.0, s.1)),
        b"VP8 " => lossy::size(body),
        _ => None,
    }
}

/// Decodes the first frame, or all of them.
pub fn decode(d: &[u8], all: bool) -> Option<WebP> {
    if !is_webp(d) {
        return None;
    }
    let (width, height) = size(d)?;
    let body = &d[12..];
    let (w, h) = (width as usize, height as usize);
    if w * h > MOST / 4 {
        return None;
    }
    if !chunks(body).any(|c| c.0 == b"ANMF") {
        let (fw, fh, channels, data) = picture(body)?;
        // The picture itself knows better than the header before it.
        return Some(WebP { width: fw, height: fh, channels, frames: vec![data] });
    }
    let mut canvas = vec![0u8; w * h * 4];
    let mut frames = Vec::new();
    for (_, f) in chunks(body).filter(|c| c.0 == b"ANMF") {
        let Some((x, y)) = u24(f, 0).zip(u24(f, 3)) else { break };
        let (x, y) = (x as usize * 2, y as usize * 2);
        let flags = f.get(15).copied().unwrap_or(0);
        let Some((fw, fh, n, data)) = f.get(16..).and_then(picture) else { break };
        let (fw, fh, n) = (fw as usize, fh as usize, n as usize);
        if x >= w || y >= h {
            break;
        }
        let across = fw.min(w - x);
        let rows = fh.min(h - y);
        for r in 0..rows {
            let to = &mut canvas[((y + r) * w + x) * 4..][..across * 4];
            for (to, from) in to.chunks_exact_mut(4).zip(data[r * fw * n..].chunks_exact(n)) {
                let a = if n == 4 { from[3] as u32 } else { 255 };
                if a == 255 || flags & 2 != 0 {
                    to[..3].copy_from_slice(&from[..3]);
                    to[3] = a as u8;
                } else if a > 0 {
                    // Over what is there, neither multiplied by its opacity.
                    let under = to[3] as u32 * (255 - a) / 255;
                    let sum = a + under;
                    for c in 0..3 {
                        to[c] = ((from[c] as u32 * a + to[c] as u32 * under + sum / 2) / sum) as u8;
                    }
                    to[3] = sum as u8;
                }
            }
        }
        frames.push(canvas.clone());
        if !all || (frames.len() + 1) * canvas.len() > MOST {
            break;
        }
        if flags & 1 != 0 {
            for r in 0..rows {
                canvas[((y + r) * w + x) * 4..][..across * 4].fill(0);
            }
        }
    }
    (!frames.is_empty()).then_some(WebP { width, height, channels: 4, frames })
}

/// The picture in these chunks: width, height, channels and samples.
fn picture(d: &[u8]) -> Option<(u32, u32, u8, Vec<u8>)> {
    let mut alpha = None;
    for (kind, body) in chunks(d) {
        match kind {
            b"ALPH" => alpha = Some(body),
            b"VP8L" => {
                let (w, h, has, p) = lossless::decode(body)?;
                let data = if has {
                    p.iter().flat_map(|v| [(v >> 16) as u8, (v >> 8) as u8, *v as u8, (v >> 24) as u8]).collect()
                } else {
                    p.iter().flat_map(|v| [(v >> 16) as u8, (v >> 8) as u8, *v as u8]).collect()
                };
                return Some((w, h, if has { 4 } else { 3 }, data));
            }
            b"VP8 " => {
                let p = lossy::decode(body)?;
                let (w, h) = (p.w, p.h);
                let alpha = alpha.and_then(|a| opacity(a, w, h));
                let n = if alpha.is_some() { 4 } else { 3 };
                let mut out = vec![0u8; w * h * n];
                rgb(&p, n, &mut out);
                if let Some(a) = alpha {
                    for (o, a) in out.chunks_exact_mut(4).zip(a) {
                        o[3] = a;
                    }
                }
                return Some((w as u32, h as u32, n as u8, out));
            }
            _ => {}
        }
    }
    None
}

/// The plane of opacity that goes with a lossy picture.
fn opacity(d: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let (head, body) = d.split_first()?;
    let mut a = match head & 3 {
        0 => body.get(..w * h)?.to_vec(),
        1 => lossless::alpha(body, w, h)?,
        _ => return None,
    };
    let filter = head >> 2 & 3;
    if filter > 0 {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let (l, t) = (if x > 0 { a[i - 1] } else { 0 }, if y > 0 { a[i - w] } else { 0 });
                let p = match (x, y) {
                    (0, 0) => 0,
                    (_, 0) => l,
                    (0, _) => t,
                    _ => match filter {
                        1 => l,
                        2 => t,
                        _ => (l as i32 + t as i32 - a[i - w - 1] as i32).clamp(0, 255) as u8,
                    },
                };
                a[i] = a[i].wrapping_add(p);
            }
        }
    }
    Some(a)
}

/// Turns planes into samples, with the colours between their centres.
fn rgb(p: &lossy::Planes, n: usize, out: &mut [u8]) {
    let (w, h) = (p.w, p.h);
    let last = h.div_ceil(2) - 1;
    let wide = w.div_ceil(2);
    let threads = if w * h > 400_000 { crate::codec::threads() } else { 1 };
    let band = h.div_ceil(threads).max(1);
    let row = |y: usize, out: &mut [u8], uv: &mut [Vec<u8>; 2]| {
        let near = y / 2;
        let far = if y & 1 == 1 { (near + 1).min(last) } else { near.saturating_sub(1) };
        for (uv, plane) in uv.iter_mut().zip([&p.u, &p.v]) {
            let at = |r: usize| &plane[(r + 1) * p.half + 1..][..wide];
            let (a, b) = (at(near), at(far));
            let edge = |a: u8, b: u8| (3 * a as u32 + b as u32 + 2 >> 2) as u8;
            uv[0] = edge(a[0], b[0]);
            for (pair, (a, b)) in uv[1..].chunks_exact_mut(2).zip(a.windows(2).zip(b.windows(2))) {
                // The nearest counts nine times, its neighbours three.
                let (p, q, r, s) = (a[0] as u32, a[1] as u32, b[0] as u32, b[1] as u32);
                let sum = p + q + r + s + 8;
                let (across, along) = (sum + 2 * (q + r) >> 3, sum + 2 * (p + s) >> 3);
                pair[0] = (across + p >> 1) as u8;
                pair[1] = (along + q >> 1) as u8;
            }
            if w & 1 == 0 {
                uv[w - 1] = edge(a[wide - 1], b[wide - 1]);
            }
        }
        let luma = &p.y[(y + 1) * p.step + 1..][..w];
        for (((o, l), u), v) in out.chunks_exact_mut(n).zip(luma).zip(&uv[0]).zip(&uv[1]) {
            let part = |v: u8, k: i32| v as i32 * k >> 8;
            let l = part(*l, 19077);
            o[0] = (l + part(*v, 26149) - 14234 >> 6).clamp(0, 255) as u8;
            o[1] = (l - part(*u, 6419) - part(*v, 13320) + 8708 >> 6).clamp(0, 255) as u8;
            o[2] = (l + part(*u, 33050) - 17685 >> 6).clamp(0, 255) as u8;
        }
    };
    std::thread::scope(|s| {
        for (i, part) in out.chunks_mut(band * w * n).enumerate() {
            let row = &row;
            let mut run = move || {
                let mut uv = [vec![0u8; w + 1], vec![0u8; w + 1]];
                for (k, o) in part.chunks_mut(w * n).enumerate() {
                    row(i * band + k, o, &mut uv);
                }
            };
            if threads > 1 {
                s.spawn(run);
            } else {
                run();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // Eleven by nine pixels each; the sums are those of libwebp's result.
    const LOSSY: &str = "524946466600000057454250565038205a0000005002009d012a0b00090002804225b00274b700019077305640310000fef95f7c30d85bd8c2d43eb8befca246380415ec1469ad5ffe02d8fe4281fef7f442dbb56f6ef8571997b7ff837a19f267a52ff0d037af85de145ab40000";
    const LOSSLESS: &str = "524946465c000000574542505650384c500000002f0a000210b93244f43f7611d1ff8041b6912a72fea477ff087361a66ddb74be602882de63b26fdf08b26d4335b8c0aeb06d1ba434bc04260683d060f085a01f881e08c4aba058fd42717a4db010420c";
    const MIXED: &str = "52494646ac00000057454250565038580a000000100000000a0000080000414c50482f0000001147201048b1c1041d1191d9a02ab66dea3ef1ab820a2aa8a0820a2ae8bd8588e87fcad7d1814d7c119b3c944b7d34005650382056000000d001009d012a0b00090002c04c25b00274010ec026c7c000fef6e384e0c76486e35fb56c5f9e6b8dbffe688f64a706844384bcf20be7f9b635bf3647f71707cb3fe9ffe0de837f03fbc0fbba381fe2913732fa000000";

    fn check(hex: &str, channels: u8, sum: u32) -> Vec<u8> {
        let d: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
        let w = decode(&d, false).unwrap();
        assert_eq!((w.width, w.height, w.channels, size(&d)), (11, 9, channels, Some((11, 9))));
        assert_eq!(crate::filter::checksum::crc32(&w.frames[0]), sum);
        d
    }

    /// Soft shades, hard edges and noise; the opacity falls to the right.
    fn picture(w: usize, h: usize, n: usize, noise: u32) -> Vec<u8> {
        let mut seed = 7u32;
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                for c in 0..n {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    let soft = 128.0 + 90.0 * ((x as f32 / 17.0).sin() * (y as f32 / 23.0).cos());
                    out.push(match c {
                        3 => 255 - (x * 40 / w) as u8 * 6,
                        _ if (x / 24 + y / 24) % 5 == 0 => 255 * (c == 0) as u8,
                        _ if noise == 0 => soft as u8 & 0xE0,
                        _ => soft as u8 + (seed >> 24) as u8 % noise as u8,
                    });
                }
            }
        }
        out
    }

    #[test]
    fn lossless_ones_come_back() {
        for n in [3, 4] {
            for noise in [0, 1, 9] {
                for (w, h) in [(1, 1), (2, 1), (1, 7), (5, 3), (17, 40), (200, 130)] {
                    let px = picture(w, h, n, noise);
                    let file = encode(w, h, n, &px, &EncodeOptions { quality: 0, lossless: true }).unwrap();
                    let back = decode(&file, false).unwrap();
                    assert_eq!((back.width as usize, back.height as usize), (w, h));
                    let k = back.channels as usize;
                    assert!(k == n || px.chunks_exact(4).all(|c| c[3] == 255));
                    assert!(back.frames[0].chunks_exact(k).zip(px.chunks_exact(n)).all(|(a, b)| a == &b[..k]), "{w}x{h}x{n}, {noise}");
                    assert!(w < 200 || file.len() < [2000, 12_000, 60_000][(noise as usize).min(2)] * (n - 2), "{noise}: {}", file.len());
                }
            }
        }
    }

    #[test]
    fn lossy_ones_look_alike() {
        for n in [3, 4] {
            let mut last = f32::INFINITY;
            for quality in [20, 60, 95, 100] {
                for (w, h) in [(1, 1), (16, 16), (17, 40), (200, 130)] {
                    let px = picture(w, h, n, 9);
                    let file = encode(w, h, n, &px, &EncodeOptions { quality, lossless: false }).unwrap();
                    assert_eq!(size(&file), Some((w as u32, h as u32)));
                    let back = decode(&file, false).unwrap();
                    assert_eq!((back.width as usize, back.height as usize), (w, h));
                    let k = back.channels as usize;
                    let (mut off, mut count) = (0.0, 0.0);
                    for (a, b) in back.frames[0].chunks_exact(k).zip(px.chunks_exact(n)) {
                        let light = |c: &[u8]| 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
                        off += (light(a) - light(b)).powi(2);
                        count += 1.0;
                        assert!(k == 3 || a[3] == b[3]);
                    }
                    if w == 200 {
                        assert!(off / count < last, "{quality}: {}", off / count);
                        last = off / count;
                    }
                }
            }
            assert!(last < 12.0, "{last}");
        }
        assert!(encode(0, 1, 3, &[], &EncodeOptions::default()).is_none());
        assert!(encode(20_000, 1, 3, &vec![0; 60_000], &EncodeOptions::default()).is_none());
    }

    #[test]
    fn pixels_are_those_of_the_reference() {
        check(LOSSY, 3, 3566075389);
        check(LOSSLESS, 4, 3731167462);
        let d = check(MIXED, 4, 1442437089);
        // Cut short it must not come to harm.
        for n in 0..d.len() {
            let _ = decode(&d[..n], true);
        }
    }
}
