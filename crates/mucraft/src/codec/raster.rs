//! Simple raster formats: the Netpbm family (PBM, PGM, PPM, PAM, PFM),
//! PCX, Truevision TGA, Sun raster, X bitmaps and pixmaps, Photoshop's
//! merged image and Kodak Photo CD.

/// 8-bit samples: gray (1), gray and alpha (2), RGB (3) or RGBA (4).
pub struct RasterImage {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: Vec<u8>,
    /// Pixels to the inch, where the file says.
    pub dpi: Option<(f32, f32)>,
}

/// Images larger than this are not decoded.
const MAX_PIXELS: usize = 1 << 28;

fn image(w: usize, h: usize, channels: usize, data: Vec<u8>) -> Option<RasterImage> {
    let mut data = data;
    fits(w, h).then_some(())?;
    data.resize(w * h * channels, 0);
    Some(RasterImage { width: w as u32, height: h as u32, channels: channels as u8, data, dpi: None })
}

fn fits(w: usize, h: usize) -> bool {
    w > 0 && h > 0 && w <= 1 << 20 && h <= 1 << 20 && w * h <= MAX_PIXELS
}

/// Whether the size in a header can be that of the picture in the file: a
/// large one has a byte for each 1024 pixels at least, however packed.
fn check(d: &[u8], w: usize, h: usize) -> Option<()> {
    (fits(w, h) && w * h <= (1 << 24) + d.len() * 1024).then_some(())
}

fn le16(d: &[u8], p: usize) -> Option<usize> {
    d.get(p..p + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
}

fn be16(d: &[u8], p: usize) -> Option<usize> {
    d.get(p..p + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn be32(d: &[u8], p: usize) -> Option<usize> {
    d.get(p..p + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// Decodes a file of one of these formats. TGA files have no signature of
/// their own and need the file's extension.
pub fn decode(d: &[u8], ext: &str) -> Option<RasterImage> {
    match d {
        [b'P', b'1'..=b'7' | b'F' | b'f', c, ..] if c.is_ascii_whitespace() || *c == b'#' => pnm(d),
        [b'8', b'B', b'P', b'S', ..] => psd(d),
        [0x59, 0xA6, 0x6A, 0x95, ..] => sun(d),
        [0x0A, 0..=5, 0 | 1, 1 | 2 | 4 | 8, ..] if d.len() > 128 => pcx(d),
        _ if d.get(2048..2055) == Some(b"PCD_IPI") => photo_cd(d),
        _ if is_xpm(d) => xpm(d),
        _ if is_xbm(d) => xbm(d),
        _ if matches!(ext, "tga" | "icb" | "vda" | "vst") || d.ends_with(b"TRUEVISION-XFILE.\0") => tga(d),
        _ => None,
    }
}

// --- Netpbm ------------------------------------------------------------------

/// The next word of a header, past comments.
fn word<'a>(d: &'a [u8], p: &mut usize) -> Option<&'a [u8]> {
    loop {
        while d.get(*p)?.is_ascii_whitespace() {
            *p += 1;
        }
        if d[*p] != b'#' {
            break;
        }
        while *d.get(*p)? != b'\n' {
            *p += 1;
        }
    }
    let s = *p;
    while d.get(*p).is_some_and(|c| !c.is_ascii_whitespace()) {
        *p += 1;
    }
    Some(&d[s..*p])
}

fn number<T: std::str::FromStr>(d: &[u8], p: &mut usize) -> Option<T> {
    std::str::from_utf8(word(d, p)?).ok()?.parse().ok()
}

fn pnm(d: &[u8]) -> Option<RasterImage> {
    let kind = d[1];
    let mut p = 2;
    if kind == b'7' {
        return pam(d);
    }
    let (w, h): (usize, usize) = (number(d, &mut p)?, number(d, &mut p)?);
    check(d, w, h)?;
    if matches!(kind, b'F' | b'f') {
        let n = if kind == b'F' { 3 } else { 1 };
        let scale: f32 = number(d, &mut p)?;
        let s = d.get(p + 1..)?;
        // Linear light, rows from the bottom.
        let mut out = vec![0u8; w * h * n];
        for (y, row) in s.chunks(w * n * 4).take(h).enumerate() {
            let at = (h - 1 - y) * w * n;
            for (o, v) in out[at..at + w * n].iter_mut().zip(row.chunks_exact(4)) {
                let b = [v[0], v[1], v[2], v[3]];
                let v = if scale < 0.0 { f32::from_le_bytes(b) } else { f32::from_be_bytes(b) };
                let v = v.clamp(0.0, 1.0);
                let v = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
                *o = (v * 255.0 + 0.5) as u8;
            }
        }
        return image(w, h, n, out);
    }
    let bits = matches!(kind, b'1' | b'4');
    let max: u32 = if bits { 1 } else { number(d, &mut p)? };
    let n = if matches!(kind, b'3' | b'6') { 3 } else { 1 };
    let total = w * h * n;
    if !(1..=65535).contains(&max) {
        return None;
    }
    let level = |v: u32| ((v.min(max) * 255 + max / 2) / max) as u8;
    let data = match kind {
        // Digits of bitmaps may stand without spaces between them.
        b'1' => d[p..].iter().filter(|c| matches!(c, b'0' | b'1')).take(total).map(|c| if *c == b'1' { 0 } else { 255 }).collect(),
        b'2' | b'3' => (0..total).map_while(|_| number::<u32>(d, &mut p)).map(level).collect(),
        b'4' => d.get(p + 1..)?.chunks(w.div_ceil(8)).take(h).flat_map(|r| (0..w).map(move |x| if r.get(x / 8).is_some_and(|b| b >> (7 - x % 8) & 1 == 1) { 0 } else { 255 })).collect(),
        _ => samples(d.get(p + 1..)?, total, max, &level),
    };
    image(w, h, n, data)
}

fn samples(s: &[u8], total: usize, max: u32, level: &dyn Fn(u32) -> u8) -> Vec<u8> {
    match max {
        255 => s[..total.min(s.len())].to_vec(),
        256.. => s.chunks_exact(2).take(total).map(|b| level(u16::from_be_bytes([b[0], b[1]]) as u32)).collect(),
        _ => s.iter().take(total).map(|&b| level(b as u32)).collect(),
    }
}

fn pam(d: &[u8]) -> Option<RasterImage> {
    let mut p = 2;
    let (mut w, mut h, mut n, mut max) = (0usize, 0usize, 0usize, 0u32);
    loop {
        match word(d, &mut p)? {
            b"WIDTH" => w = number(d, &mut p)?,
            b"HEIGHT" => h = number(d, &mut p)?,
            b"DEPTH" => n = number(d, &mut p)?,
            b"MAXVAL" => max = number(d, &mut p)?,
            b"ENDHDR" => break,
            _ => {
                while *d.get(p)? != b'\n' {
                    p += 1;
                }
            }
        }
    }
    check(d, w, h)?;
    if !(1..=16).contains(&n) || !(1..=65535).contains(&max) {
        return None;
    }
    let level = |v: u32| ((v.min(max) * 255 + max / 2) / max) as u8;
    let v = samples(d.get(p + 1..)?, w * h * n, max, &level);
    if n <= 4 {
        return image(w, h, n, v);
    }
    image(w, h, 3, v.chunks(n).flat_map(|c| [c[0], c[1 % c.len()], c[2 % c.len()]]).collect())
}

// --- PCX ----------------------------------------------------------------------

fn pcx(d: &[u8]) -> Option<RasterImage> {
    let (bits, planes) = (d[3] as usize, d[65] as usize);
    let (x0, y0, x1, y1) = (le16(d, 4)?, le16(d, 6)?, le16(d, 8)?, le16(d, 10)?);
    let (w, h) = ((x1 + 1).checked_sub(x0)?, (y1 + 1).checked_sub(y0)?);
    check(d, w, h)?;
    let stride = le16(d, 66)?.max((w * bits).div_ceil(8));
    if !(1..=4).contains(&planes) || stride > 1 << 20 {
        return None;
    }
    let row = stride * planes;
    let mut raw = Vec::with_capacity(row * h);
    let mut p = 128;
    while raw.len() < row * h {
        let Some(&b) = d.get(p) else { break };
        p += 1;
        if d[2] == 1 && b >= 0xC0 {
            let v = d.get(p).copied().unwrap_or(0);
            p += 1;
            raw.resize(raw.len() + (b & 0x3F) as usize, v);
        } else {
            raw.push(b);
        }
    }
    raw.resize(row * h, 0);
    let mut img = if bits == 8 && planes >= 3 {
        let mut out = Vec::with_capacity(w * h * 3);
        for r in raw.chunks(row) {
            out.extend((0..w).flat_map(|x| [r[x], r[stride + x], r[2 * stride + x]]));
        }
        image(w, h, 3, out)?
    } else {
        let big = d.len().checked_sub(769).filter(|&a| bits == 8 && d[a] == 12).map(|a| &d[a + 1..]);
        let depth = bits * planes;
        let pal: Vec<[u8; 3]> = match (big, depth) {
            (Some(p), _) => p.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            (None, 8) => (0..=255).map(|v| [v; 3]).collect(),
            // Early versions have no palette of their own.
            (None, 1) => vec![[0; 3], [255; 3]],
            _ if d[1] == 3 => (0..16u8).map(|i| { let l = if i & 8 != 0 { 85 } else { 0 }; let f = |b: u8| (i >> b & 1) * 170 + l; [f(2), f(1), f(0)] }).collect(),
            _ => d[16..64].chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
        };
        let mut out = Vec::with_capacity(w * h * 3);
        for r in raw.chunks(row) {
            for x in 0..w {
                let mut v = 0usize;
                for k in (0..planes).rev() {
                    let bit = x * bits;
                    let b = r[k * stride + bit / 8] as usize;
                    v = v << bits | b >> (8 - bits - bit % 8) & ((1 << bits) - 1);
                }
                out.extend_from_slice(pal.get(v).unwrap_or(&[0; 3]));
            }
        }
        image(w, h, 3, out)?
    };
    img.dpi = dpi(le16(d, 12)? as f32, le16(d, 14)? as f32);
    Some(img)
}

/// A resolution that makes sense.
fn dpi(x: f32, y: f32) -> Option<(f32, f32)> {
    ((10.0..10_000.0).contains(&x) && (10.0..10_000.0).contains(&y)).then_some((x, y))
}

// --- TGA ----------------------------------------------------------------------

fn tga(d: &[u8]) -> Option<RasterImage> {
    let h = d.get(..18)?;
    let (id, mapped, kind) = (h[0] as usize, h[1], h[2]);
    let (first, count, entry) = (le16(d, 3)?, le16(d, 5)?, h[7] as usize);
    let (w, ht, depth, flags) = (le16(d, 12)?, le16(d, 14)?, h[16] as usize, h[17]);
    check(d, w, ht)?;
    if !matches!(kind, 1 | 2 | 3 | 9 | 10 | 11) || mapped > 1 || !matches!(depth, 8 | 15 | 16 | 24 | 32) {
        return None;
    }
    let mut p = 18 + id;
    let rgba = |b: &[u8], alpha: bool| -> [u8; 4] {
        match b {
            [l, h] => {
                let v = *l as u32 | (*h as u32) << 8;
                let f = |s: u32| ((v >> s & 31) * 255 / 31) as u8;
                [f(10), f(5), f(0), if alpha && v >> 15 == 0 { 0 } else { 255 }]
            }
            [b, g, r] => [*r, *g, *b, 255],
            [b, g, r, a] => [*r, *g, *b, if alpha { *a } else { 255 }],
            _ => [b.first().copied().unwrap_or(0); 4],
        }
    };
    let mut map = Vec::new();
    if mapped == 1 {
        let n = entry.div_ceil(8);
        if n == 0 || n > 4 {
            return None;
        }
        map = d.get(p..p + count * n)?.chunks(n).map(|c| rgba(c, entry == 32)).collect();
        p += count * n;
    }
    let n = depth.div_ceil(8);
    let mut raw = Vec::with_capacity(w * ht * n);
    if kind < 9 {
        raw.extend_from_slice(d.get(p..)?.get(..w * ht * n).unwrap_or(&d[p..]));
    } else {
        while raw.len() < w * ht * n {
            let Some(&b) = d.get(p) else { break };
            let k = (b & 0x7F) as usize + 1;
            p += 1;
            if b & 0x80 != 0 {
                let Some(px) = d.get(p..p + n) else { break };
                (0..k).for_each(|_| raw.extend_from_slice(px));
                p += n;
            } else {
                let Some(px) = d.get(p..p + k * n) else { break };
                raw.extend_from_slice(px);
                p += k * n;
            }
        }
    }
    raw.resize(w * ht * n, 0);
    let alpha_bits = flags & 15;
    let gray = matches!(kind, 3 | 11) && n == 1;
    let mut px: Vec<[u8; 4]> = match kind {
        1 | 9 => raw.chunks(n).map(|c| c.iter().rev().fold(0usize, |v, b| v << 8 | *b as usize)).map(|i| i.checked_sub(first).and_then(|i| map.get(i)).copied().unwrap_or([0, 0, 0, 255])).collect(),
        _ if gray => raw.iter().map(|&v| [v, v, v, 255]).collect(),
        _ => raw.chunks(n).map(|c| rgba(c, alpha_bits > 0)).collect(),
    };
    // Some programs leave the alpha of opaque pictures empty.
    if px.iter().all(|p| p[3] == 0) {
        px.iter_mut().for_each(|p| p[3] = 255);
    }
    if flags & 0x20 == 0 {
        let rows: Vec<[u8; 4]> = px.chunks(w).rev().flatten().copied().collect();
        px = rows;
    }
    if flags & 0x10 != 0 {
        px.chunks_mut(w).for_each(|r| r.reverse());
    }
    if gray {
        return image(w, ht, 1, px.iter().map(|p| p[0]).collect());
    }
    if px.iter().all(|p| p[3] == 255) {
        return image(w, ht, 3, px.iter().flat_map(|p| [p[0], p[1], p[2]]).collect());
    }
    image(w, ht, 4, px.concat())
}

// --- Sun raster ----------------------------------------------------------------

fn sun(d: &[u8]) -> Option<RasterImage> {
    let (w, h, depth, kind, map_len) = (be32(d, 4)?, be32(d, 8)?, be32(d, 12)?, be32(d, 20)?, be32(d, 28)?);
    check(d, w, h)?;
    if !matches!(depth, 1 | 8 | 24 | 32) {
        return None;
    }
    let map = d.get(32..32usize.checked_add(map_len)?)?;
    let s = &d[32 + map_len..];
    // Rows take whole 16-bit units.
    let stride = (w * depth).div_ceil(16) * 2;
    let mut raw = Vec::with_capacity(stride * h);
    if kind == 2 {
        let mut it = s.iter().copied();
        while raw.len() < stride * h {
            let Some(b) = it.next() else { break };
            if b != 0x80 {
                raw.push(b);
                continue;
            }
            match it.next() {
                Some(0) | None => raw.push(0x80),
                Some(n) => {
                    let v = it.next().unwrap_or(0);
                    raw.resize(raw.len() + n as usize + 1, v);
                }
            }
        }
    } else {
        raw.extend_from_slice(&s[..s.len().min(stride * h)]);
    }
    raw.resize(stride * h, 0);
    let k = map_len / 3;
    let color = |i: usize| if i < k { [map[i], map[k + i], map[2 * k + i]] } else { [i as u8; 3] };
    let mut out = Vec::with_capacity(w * h * 3);
    for r in raw.chunks(stride) {
        match depth {
            1 => out.extend((0..w).flat_map(|x| {
                let b = (r[x / 8] >> (7 - x % 8) & 1) as usize;
                if k > 0 { color(b) } else { [if b == 1 { 0 } else { 255 }; 3] }
            })),
            8 => out.extend(r[..w].iter().flat_map(|&v| color(v as usize))),
            _ => out.extend(r.chunks_exact(depth / 8).take(w).flat_map(|p| {
                let p = &p[p.len() - 3..];
                if kind == 3 { [p[0], p[1], p[2]] } else { [p[2], p[1], p[0]] }
            })),
        }
    }
    image(w, h, 3, out)
}

// --- X bitmaps and pixmaps -----------------------------------------------------

fn is_xbm(d: &[u8]) -> bool {
    let head = &d[..d.len().min(2048)];
    let has = |w: &[u8]| head.windows(w.len()).any(|x| x == w);
    has(b"#define") && has(b"_width") && has(b"_height") && has(b"bits")
}

fn xbm(d: &[u8]) -> Option<RasterImage> {
    let text = std::str::from_utf8(d).ok().map(str::to_string).unwrap_or_else(|| d.iter().map(|&b| b as char).collect());
    let size = |name: &str| text.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        (w.next() == Some("#define") && w.next()?.ends_with(name)).then(|| w.next()?.parse::<usize>().ok()).flatten()
    });
    let (w, h) = (size("_width")?, size("_height")?);
    check(d, w, h)?;
    let (head, body) = text.split_once('{')?;
    // X10 bitmaps have 16 bits to a number.
    let wide = head.rsplit("#define").next().is_some_and(|l| l.contains("short"));
    let bytes: Vec<u8> = body
        .split(['}', ';'])
        .next()?
        .split(',')
        .filter_map(|v| {
            let v = v.trim();
            match v.strip_prefix("0x").or(v.strip_prefix("0X")) {
                Some(x) => u16::from_str_radix(x, 16).ok(),
                None => v.parse().ok(),
            }
        })
        .flat_map(|v| if wide { v.to_le_bytes().to_vec() } else { vec![v as u8] })
        .collect();
    let stride = if wide { w.div_ceil(16) * 2 } else { w.div_ceil(8) };
    let out = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| if bytes.get(y * stride + x / 8).is_some_and(|b| b >> (x % 8) & 1 == 1) { 0 } else { 255 }).collect();
    image(w, h, 1, out)
}

fn is_xpm(d: &[u8]) -> bool {
    let head = &d[..d.len().min(512)];
    head.windows(3).any(|w| w == b"XPM") && head.starts_with(b"/*") || head.starts_with(b"! XPM2")
}

fn xpm(d: &[u8]) -> Option<RasterImage> {
    let text = String::from_utf8_lossy(d);
    // The strings of the array; the XPM2 form has them as plain lines.
    let lines: Vec<&str> = if text.starts_with("! XPM2") {
        text.lines().skip(1).filter(|l| !l.starts_with('!')).collect()
    } else {
        text.split('"').skip(1).step_by(2).collect()
    };
    let head: Vec<usize> = lines.first()?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let &[w, h, colors, n, ..] = &head[..] else { return None };
    check(d, w, h)?;
    if n == 0 || n > 8 || colors > 1 << 20 {
        return None;
    }
    let mut map = std::collections::HashMap::new();
    for l in lines.get(1..1 + colors)? {
        let key = l.as_bytes().get(..n)?;
        let words: Vec<&str> = l.get(n..)?.split_whitespace().collect();
        // Colour, else gray, else black and white.
        let value = ["c", "g", "g4", "m"].iter().find_map(|k| {
            let i = words.iter().position(|w| w == k)?;
            let v: Vec<&str> = words[i + 1..].iter().copied().take_while(|w| !matches!(*w, "c" | "g" | "g4" | "m" | "s")).collect();
            Some(v.join(" "))
        })?;
        map.insert(key.to_vec(), x_color(&value));
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for l in lines.get(1 + colors..)?.iter().take(h) {
        out.extend(l.as_bytes().chunks(n).take(w).flat_map(|k| map.get(k).copied().unwrap_or([0; 4])));
        out.resize(out.len().next_multiple_of(w * 4), 0);
    }
    out.resize(w * h * 4, 0);
    if out.chunks_exact(4).all(|p| p[3] == 255) {
        return image(w, h, 3, out.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect());
    }
    image(w, h, 4, out)
}

fn x_color(v: &str) -> [u8; 4] {
    let v = v.trim().to_ascii_lowercase();
    if v == "none" {
        return [0; 4];
    }
    if let Some(x) = v.strip_prefix('#').filter(|x| x.len() % 3 == 0 && x.is_ascii() && !x.is_empty()) {
        let k = x.len() / 3;
        let c = |i: usize| {
            let p = &x[i * k..(i + 1) * k];
            let n = u32::from_str_radix(&p[..k.min(2)], 16).unwrap_or(0) as u8;
            if k == 1 { n * 17 } else { n }
        };
        return [c(0), c(1), c(2), 255];
    }
    let plain: String = v.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(n) = plain.strip_prefix("gray").or(plain.strip_prefix("grey")).and_then(|n| n.parse::<f32>().ok()) {
        return [(n.clamp(0.0, 100.0) * 2.55 + 0.5) as u8, (n.clamp(0.0, 100.0) * 2.55 + 0.5) as u8, (n.clamp(0.0, 100.0) * 2.55 + 0.5) as u8, 255];
    }
    // X11's names go on with shades: "red3" is a darker red.
    let base = plain.trim_end_matches(|c: char| c.is_ascii_digit());
    let [r, g, b] = crate::formats::svg::parse_color(&plain, [0; 3]).or_else(|| crate::formats::svg::parse_color(base, [0; 3])).unwrap_or([0; 3]);
    let k = match &plain[base.len()..] {
        "2" => 0.932,
        "3" => 0.804,
        "4" => 0.545,
        _ => 1.0,
    };
    let f = |v: u8| (v as f32 * k + 0.5) as u8;
    [f(r), f(g), f(b), 255]
}

// --- Photoshop -------------------------------------------------------------------

fn psd(d: &[u8]) -> Option<RasterImage> {
    let big = be16(d, 4)? == 2;
    let (n, h, w, depth, mode) = (be16(d, 12)?, be32(d, 14)?, be32(d, 18)?, be16(d, 22)?, be16(d, 24)?);
    check(d, w, h)?;
    if n == 0 || n > 56 || !matches!(depth, 1 | 8 | 16 | 32) {
        return None;
    }
    let section = |p: usize| -> Option<(&[u8], usize)> {
        let end = (p + 4).checked_add(be32(d, p)?)?;
        Some((d.get(p + 4..end)?, end))
    };
    let (palette, p) = section(26)?;
    let (resources, p) = section(p)?;
    let (layers, p) = if big {
        let len = be32(d, p + 4)?;
        (d.get(p + 8..(p + 8).checked_add(len)?)?, p + 8 + len)
    } else {
        section(p)?
    };
    // A negative count of layers says that the first extra channel is the
    // transparency of the merged picture.
    let at = if big { 8 } else { 4 };
    let see_through = be16(layers, at).is_some_and(|c| c >= 0x8000);
    let method = be16(d, p)?;
    let s = &d[p + 2..];
    let stride = (w * depth).div_ceil(8);
    let colors = match mode {
        0 | 1 | 2 | 8 => 1,
        4 => 4,
        3 | 9 => 3,
        _ => n.min(3),
    };
    if n < colors {
        return None;
    }
    let keep = (colors + (see_through && n > colors) as usize).min(n);
    let mut planes: Vec<Vec<u8>> = Vec::with_capacity(keep);
    match method {
        0 => {
            for k in 0..keep {
                let a = (k * stride * h).min(s.len());
                planes.push(s[a..(a + stride * h).min(s.len())].to_vec());
            }
        }
        1 => {
            let size = if big { 4 } else { 2 };
            let mut q = n * h * size;
            for k in 0..keep {
                let mut v = Vec::with_capacity(stride * h);
                for y in 0..h {
                    let at = (k * h + y) * size;
                    let len = if big { be32(s, at)? } else { be16(s, at)? };
                    let row = s.get(q..(q + len).min(s.len())).unwrap_or(&[]);
                    q += len;
                    let (mut r, start) = (0, v.len());
                    while r < row.len() && v.len() < start + stride {
                        let c = row[r] as i8;
                        r += 1;
                        if c >= 0 {
                            let e = (r + c as usize + 1).min(row.len());
                            v.extend_from_slice(&row[r..e]);
                            r = e;
                        } else if c != -128 {
                            let b = row.get(r).copied().unwrap_or(0);
                            v.resize(v.len() + (1 - c as isize) as usize, b);
                            r += 1;
                        }
                    }
                    v.resize(start + stride, 0);
                }
                planes.push(v);
            }
        }
        _ => return None,
    }
    let planes: Vec<Vec<u8>> = planes
        .into_iter()
        .map(|v| {
            let mut v: Vec<u8> = match depth {
                1 => v.chunks(stride).flat_map(|r| (0..w).map(move |x| if r[x / 8] >> (7 - x % 8) & 1 == 1 { 0 } else { 255 })).collect(),
                16 => v.chunks_exact(2).map(|b| b[0]).collect(),
                32 => v
                    .chunks_exact(4)
                    .map(|b| {
                        let v = f32::from_be_bytes([b[0], b[1], b[2], b[3]]).clamp(0.0, 1.0);
                        ((if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0 + 0.5) as u8
                    })
                    .collect(),
                _ => v,
            };
            v.resize(w * h, 0);
            v
        })
        .collect();
    let alpha = planes.get(colors);
    let total = w * h;
    let mut out = Vec::with_capacity(total * 4);
    let rgb = |i: usize| -> [u8; 3] {
        let v = |k: usize| planes[k][i];
        match mode {
            2 => {
                let k = v(0) as usize;
                [0, 256, 512].map(|o| palette.get(o + k).copied().unwrap_or(0))
            }
            4 => crate::render::colorspace::cmyk8_to_rgb8(255 - v(0), 255 - v(1), 255 - v(2), 255 - v(3)),
            9 => lab(v(0), v(1), v(2)),
            _ if colors == 1 => [v(0); 3],
            _ => [v(0), v(1 % colors), v(2 % colors)],
        }
    };
    for i in 0..total {
        out.extend_from_slice(&rgb(i));
        if let Some(a) = alpha {
            let a = a[i];
            // The colours are mixed with white.
            if a != 0 && a != 255 {
                let at = out.len() - 3;
                for c in &mut out[at..] {
                    *c = (((*c as i32 - 255) * 255 + a as i32 / 2) / a as i32 + 255).clamp(0, 255) as u8;
                }
            }
            out.push(a);
        }
    }
    let mut img = image(w, h, if alpha.is_some() { 4 } else { 3 }, out)?;
    // Resolution: the resource 1005, in 1/65536 pixels to the inch.
    let mut p = 0;
    while resources.get(p..p + 4) == Some(b"8BIM") {
        let id = be16(resources, p + 4)?;
        let name = (*resources.get(p + 6)? as usize + 1).next_multiple_of(2);
        let len = be32(resources, p + 6 + name)?;
        let at = p + 10 + name;
        if id == 1005 {
            img.dpi = dpi(be32(resources, at)? as f32 / 65536.0, be32(resources, at + 8)? as f32 / 65536.0);
        }
        p = at + len.next_multiple_of(2);
    }
    Some(img)
}

/// CIE L*a*b* (D50) to sRGB.
fn lab(l: u8, a: u8, b: u8) -> [u8; 3] {
    let (l, a, b) = (l as f32 / 2.55, a as f32 - 128.0, b as f32 - 128.0);
    let y = (l + 16.0) / 116.0;
    let f = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { (t - 4.0 / 29.0) * 108.0 / 841.0 };
    let (x, y, z) = (0.9642 * f(y + a / 500.0), f(y), 0.8249 * f(y - b / 200.0));
    [3.1339 * x - 1.6169 * y - 0.4906 * z, -0.9788 * x + 1.9161 * y + 0.0335 * z, 0.0719 * x - 0.2290 * y + 1.4052 * z].map(|v| {
        let v = v.clamp(0.0, 1.0);
        ((if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0 + 0.5) as u8
    })
}

// --- Photo CD ----------------------------------------------------------------------

/// The base image of an image pack, 768 by 512 pixels.
fn photo_cd(d: &[u8]) -> Option<RasterImage> {
    const W: usize = 768;
    const H: usize = 512;
    let s = d.get(96 * 2048..)?.get(..W * H * 3 / 2)?;
    let mut px = Vec::with_capacity(W * H * 3);
    for pair in s.chunks(W * 3) {
        let (luma, chroma) = pair.split_at(W * 2);
        for row in luma.chunks(W) {
            for (x, &y) in row.iter().enumerate() {
                let l = 1.3584 * y as f32;
                let (c1, c2) = (2.2179 * (chroma[x / 2] as f32 - 156.0), 1.8215 * (chroma[W / 2 + x / 2] as f32 - 137.0));
                px.extend([l + c2, l - 0.194 * c1 - 0.509 * c2, l + c1].map(|v| v.clamp(0.0, 255.0) as u8));
            }
        }
    }
    // Quarter turns counterclockwise.
    let turns = d.get(2048 + 0x602).map_or(0, |b| b & 3);
    let at = |x: usize, y: usize| { let i = (y * W + x) * 3; [px[i], px[i + 1], px[i + 2]] };
    let out: Vec<u8> = match turns {
        1 => (0..W).flat_map(|y| (0..H).map(move |x| (W - 1 - y, x))).flat_map(|(x, y)| at(x, y)).collect(),
        3 => (0..W).flat_map(|y| (0..H).map(move |x| (y, H - 1 - x))).flat_map(|(x, y)| at(x, y)).collect(),
        2 => px.chunks_exact(3).rev().flatten().copied().collect(),
        _ => return image(W, H, 3, px),
    };
    if turns == 2 { image(W, H, 3, out) } else { image(H, W, 3, out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(d: &[u8], ext: &str) -> (u32, u32, u8, Vec<u8>) {
        let i = decode(d, ext).unwrap();
        (i.width, i.height, i.channels, i.data)
    }

    #[test]
    fn netpbm() {
        assert_eq!(get(b"P1\n# c\n3 2\n101\n0 1 0", ""), (3, 2, 1, vec![0, 255, 0, 255, 0, 255]));
        assert_eq!(get(b"P4 9 1 \x80\x80", ""), (9, 1, 1, vec![0, 255, 255, 255, 255, 255, 255, 255, 0]));
        assert_eq!(get(b"P3 1 1 15 15 0 5", ""), (1, 1, 3, vec![255, 0, 85]));
        assert_eq!(get(b"P5 2 1 65535\n\xFF\xFF\x80\x00", ""), (2, 1, 1, vec![255, 128]));
        assert_eq!(get(b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n\x01\x02\x03\x04", ""), (1, 1, 4, vec![1, 2, 3, 4]));
        assert!(decode(b"P6 99999999 99999999 255 ", "").is_none());
    }

    #[test]
    fn x_files() {
        let x = b"#define a_width 10\n#define a_height 1\nstatic char a_bits[] = { 0x01, 0x02 };";
        assert_eq!(get(x, "").3, [0, 255, 255, 255, 255, 255, 255, 255, 255, 0]);
        let x = b"/* XPM */\nstatic char *x[] = {\"2 1 2 1\", \"a c #F00\", \"b s x c None m white\", \"ab\"};";
        assert_eq!(get(x, ""), (2, 1, 4, vec![255, 0, 0, 255, 0, 0, 0, 0]));
        assert_eq!(x_color("grey50"), [128, 128, 128, 255]);
    }

    #[test]
    fn tga_rows_start_at_the_bottom() {
        let mut t = vec![0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 2, 0, 24, 0];
        t.extend([0x00, 1, 2, 3, 0x80, 4, 5, 6]);
        assert_eq!(get(&t, "tga"), (1, 2, 3, vec![6, 5, 4, 3, 2, 1]));
        // Nobody has a picture of 256 million pixels in these few bytes.
        t[12..16].copy_from_slice(&[0, 64, 0, 64]);
        assert!(decode(&t, "tga").is_none());
    }
}
