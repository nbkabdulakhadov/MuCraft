//! Colours of CSS: names, `rgb()`, `hsl()`, `hwb()`, `lab()`, `lch()`,
//! `oklab()`, `oklch()`, `color()` and `color-mix()`.

use super::css::{split, Tok, Unit};

/// Red, green, blue and opacity.
pub type Color = [u8; 4];

pub const BLACK: Color = [0, 0, 0, 255];
pub const CLEAR: Color = [0; 4];

#[rustfmt::skip]
const NAMES: &[(&str, u32)] = &[
    ("aliceblue", 0xF0F8FF), ("antiquewhite", 0xFAEBD7), ("aqua", 0x00FFFF), ("aquamarine", 0x7FFFD4), ("azure", 0xF0FFFF), ("beige", 0xF5F5DC), ("bisque", 0xFFE4C4),
    ("black", 0), ("blanchedalmond", 0xFFEBCD), ("blue", 0x0000FF), ("blueviolet", 0x8A2BE2), ("brown", 0xA52A2A), ("burlywood", 0xDEB887), ("cadetblue", 0x5F9EA0),
    ("chartreuse", 0x7FFF00), ("chocolate", 0xD2691E), ("coral", 0xFF7F50), ("cornflowerblue", 0x6495ED), ("cornsilk", 0xFFF8DC), ("crimson", 0xDC143C), ("cyan", 0x00FFFF),
    ("darkblue", 0x00008B), ("darkcyan", 0x008B8B), ("darkgoldenrod", 0xB8860B), ("darkgray", 0xA9A9A9), ("darkgreen", 0x006400), ("darkgrey", 0xA9A9A9), ("darkkhaki", 0xBDB76B),
    ("darkmagenta", 0x8B008B), ("darkolivegreen", 0x556B2F), ("darkorange", 0xFF8C00), ("darkorchid", 0x9932CC), ("darkred", 0x8B0000), ("darksalmon", 0xE9967A),
    ("darkseagreen", 0x8FBC8F), ("darkslateblue", 0x483D8B), ("darkslategray", 0x2F4F4F), ("darkslategrey", 0x2F4F4F), ("darkturquoise", 0x00CED1), ("darkviolet", 0x9400D3),
    ("deeppink", 0xFF1493), ("deepskyblue", 0x00BFFF), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1E90FF), ("firebrick", 0xB22222), ("floralwhite", 0xFFFAF0),
    ("forestgreen", 0x228B22), ("fuchsia", 0xFF00FF), ("gainsboro", 0xDCDCDC), ("ghostwhite", 0xF8F8FF), ("gold", 0xFFD700), ("goldenrod", 0xDAA520), ("gray", 0x808080),
    ("green", 0x008000), ("greenyellow", 0xADFF2F), ("grey", 0x808080), ("honeydew", 0xF0FFF0), ("hotpink", 0xFF69B4), ("indianred", 0xCD5C5C), ("indigo", 0x4B0082),
    ("ivory", 0xFFFFF0), ("khaki", 0xF0E68C), ("lavender", 0xE6E6FA), ("lavenderblush", 0xFFF0F5), ("lawngreen", 0x7CFC00), ("lemonchiffon", 0xFFFACD), ("lightblue", 0xADD8E6),
    ("lightcoral", 0xF08080), ("lightcyan", 0xE0FFFF), ("lightgoldenrodyellow", 0xFAFAD2), ("lightgray", 0xD3D3D3), ("lightgreen", 0x90EE90), ("lightgrey", 0xD3D3D3),
    ("lightpink", 0xFFB6C1), ("lightsalmon", 0xFFA07A), ("lightseagreen", 0x20B2AA), ("lightskyblue", 0x87CEFA), ("lightslategray", 0x778899), ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xB0C4DE), ("lightyellow", 0xFFFFE0), ("lime", 0x00FF00), ("limegreen", 0x32CD32), ("linen", 0xFAF0E6), ("magenta", 0xFF00FF), ("maroon", 0x800000),
    ("mediumaquamarine", 0x66CDAA), ("mediumblue", 0x0000CD), ("mediumorchid", 0xBA55D3), ("mediumpurple", 0x9370DB), ("mediumseagreen", 0x3CB371), ("mediumslateblue", 0x7B68EE),
    ("mediumspringgreen", 0x00FA9A), ("mediumturquoise", 0x48D1CC), ("mediumvioletred", 0xC71585), ("midnightblue", 0x191970), ("mintcream", 0xF5FFFA), ("mistyrose", 0xFFE4E1),
    ("moccasin", 0xFFE4B5), ("navajowhite", 0xFFDEAD), ("navy", 0x000080), ("oldlace", 0xFDF5E6), ("olive", 0x808000), ("olivedrab", 0x6B8E23), ("orange", 0xFFA500),
    ("orangered", 0xFF4500), ("orchid", 0xDA70D6), ("palegoldenrod", 0xEEE8AA), ("palegreen", 0x98FB98), ("paleturquoise", 0xAFEEEE), ("palevioletred", 0xDB7093),
    ("papayawhip", 0xFFEFD5), ("peachpuff", 0xFFDAB9), ("peru", 0xCD853F), ("pink", 0xFFC0CB), ("plum", 0xDDA0DD), ("powderblue", 0xB0E0E6), ("purple", 0x800080),
    ("rebeccapurple", 0x663399), ("red", 0xFF0000), ("rosybrown", 0xBC8F8F), ("royalblue", 0x4169E1), ("saddlebrown", 0x8B4513), ("salmon", 0xFA8072), ("sandybrown", 0xF4A460),
    ("seagreen", 0x2E8B57), ("seashell", 0xFFF5EE), ("sienna", 0xA0522D), ("silver", 0xC0C0C0), ("skyblue", 0x87CEEB), ("slateblue", 0x6A5ACD), ("slategray", 0x708090),
    ("slategrey", 0x708090), ("snow", 0xFFFAFA), ("springgreen", 0x00FF7F), ("steelblue", 0x4682B4), ("tan", 0xD2B48C), ("teal", 0x008080), ("thistle", 0xD8BFD8),
    ("tomato", 0xFF6347), ("turquoise", 0x40E0D0), ("violet", 0xEE82EE), ("wheat", 0xF5DEB3), ("white", 0xFFFFFF), ("whitesmoke", 0xF5F5F5), ("yellow", 0xFFFF00),
    ("yellowgreen", 0x9ACD32),
    // Those of the system.
    ("canvas", 0xFFFFFF), ("canvastext", 0), ("linktext", 0x0000EE), ("visitedtext", 0x551A8B), ("activetext", 0xFF0000), ("buttonface", 0xEFEFEF), ("buttontext", 0),
    ("buttonborder", 0), ("field", 0xFFFFFF), ("fieldtext", 0), ("highlight", 0x0078D7), ("highlighttext", 0xFFFFFF), ("graytext", 0x808080), ("mark", 0xFFFF00), ("marktext", 0),
];

fn byte(v: f32) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

fn hex(h: &str) -> Option<Color> {
    let d: Vec<u8> = h.chars().map(|c| c.to_digit(16).map(|v| v as u8)).collect::<Option<_>>()?;
    Some(match d.len() {
        3 => [d[0] * 17, d[1] * 17, d[2] * 17, 255],
        4 => [d[0] * 17, d[1] * 17, d[2] * 17, d[3] * 17],
        6 => [d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5], 255],
        8 => [d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5], d[6] * 16 + d[7]],
        _ => return None,
    })
}

fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    let f = |n: f32| {
        let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

/// Linear light to sRGB.
fn gamma(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn oklab(l: f32, a: f32, b: f32) -> [f32; 3] {
    let m = [l + 0.396_337_78 * a + 0.215_803_76 * b, l - 0.105_561_346 * a - 0.063_854_17 * b, l - 0.089_484_18 * a - 1.291_485_5 * b].map(|v| v * v * v);
    [
        4.076_741_7 * m[0] - 3.307_711_6 * m[1] + 0.230_969_94 * m[2],
        -1.268_438 * m[0] + 2.609_757_4 * m[1] - 0.341_319_38 * m[2],
        -0.004_196_086_3 * m[0] - 0.703_418_6 * m[1] + 1.707_614_7 * m[2],
    ]
    .map(gamma)
}

fn to_oklab(c: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = c.map(linear);
    let m = [
        0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b,
        0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b,
        0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b,
    ]
    .map(f32::cbrt);
    [
        0.210_454_26 * m[0] + 0.793_617_8 * m[1] - 0.004_072_047 * m[2],
        1.977_998_5 * m[0] - 2.428_592_2 * m[1] + 0.450_593_7 * m[2],
        0.025_904_037 * m[0] + 0.782_771_77 * m[1] - 0.808_675_77 * m[2],
    ]
}

fn lab(l: f32, a: f32, b: f32) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let f = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { (t - 4.0 / 29.0) * 3.0 * (6.0f32 / 29.0).powi(2) };
    // White of D50, to linear sRGB.
    let (x, y, z) = (0.9643 * f(fy + a / 500.0), f(fy), 0.8251 * f(fy - b / 200.0));
    [3.1338561 * x - 1.6168667 * y - 0.4906146 * z, -0.9787684 * x + 1.9161415 * y + 0.033454 * z, 0.0719453 * x - 0.2289914 * y + 1.4052427 * z].map(gamma)
}

/// The colour that tokens say; `current` is for `currentcolor`.
pub fn parse(t: &Tok, current: Color) -> Option<Color> {
    match t {
        Tok::Hash(h) => hex(h),
        Tok::Ident(n) => match &**n {
            "transparent" => Some(CLEAR),
            "currentcolor" => Some(current),
            n => NAMES.iter().find(|c| c.0 == n).map(|c| [(c.1 >> 16) as u8, (c.1 >> 8) as u8, c.1 as u8, 255]),
        },
        Tok::Func(f, a) => function(f, a, current),
        _ => None,
    }
}

fn function(f: &str, a: &[Tok], current: Color) -> Option<Color> {
    if f == "color-mix" {
        let mut p = split(a);
        let space = p.next()?.get(1).and_then(|t| t.ident()).unwrap_or("oklab").to_string();
        let one = |t: &[Tok]| -> Option<(Color, Option<f32>)> {
            let c = t.iter().find_map(|t| parse(t, current))?;
            Some((c, t.iter().find_map(|t| if let Tok::Pct(v) = t { Some(*v) } else { None })))
        };
        let ((c1, p1), (c2, p2)) = (one(p.next()?)?, one(p.next()?)?);
        let (p1, p2) = match (p1, p2) {
            (None, None) => (0.5, 0.5),
            (Some(a), None) => (a, 1.0 - a),
            (None, Some(b)) => (1.0 - b, b),
            (Some(a), Some(b)) => (a, b),
        };
        let sum = p1 + p2;
        if sum <= 0.0 {
            return None;
        }
        let (w1, w2) = (p1 / sum, p2 / sum);
        let (a1, a2) = (c1[3] as f32 / 255.0, c2[3] as f32 / 255.0);
        let alpha = a1 * w1 + a2 * w2;
        let ok = !space.starts_with("srgb") && space != "hsl" && space != "hwb";
        let to = |c: Color| {
            let c = [c[0], c[1], c[2]].map(|v| v as f32 / 255.0);
            if ok { to_oklab(c) } else { c }
        };
        let (x, y) = (to(c1), to(c2));
        let mut m = [0.0; 3];
        for i in 0..3 {
            m[i] = if alpha > 0.0 { (x[i] * a1 * w1 + y[i] * a2 * w2) / alpha } else { 0.0 };
        }
        let m = if ok { oklab(m[0], m[1], m[2]) } else { m };
        let m = m.map(|v| byte(v * 255.0));
        return Some([m[0], m[1], m[2], byte(alpha * sum.min(1.0) * 255.0)]);
    }
    if f == "light-dark" {
        return split(a).next()?.iter().find_map(|t| parse(t, current));
    }
    // Numbers, with or without commas; the opacity comes after a slash.
    // Colours that start from another one take their numbers from it.
    let mut a = a;
    if a.first().is_some_and(|t| t.is("from")) {
        let from = parse(a.get(1)?, current)?;
        if a[2..].iter().filter(|t| matches!(t, Tok::Ident(_))).count() >= 3 {
            let mut c = from;
            if let Some(i) = a.iter().position(|t| *t == Tok::Slash) {
                match a.get(i + 1) {
                    Some(Tok::Num(v) | Tok::Pct(v)) => c[3] = byte(v * 255.0),
                    _ => {}
                }
            }
            return Some(c);
        }
        a = &a[2..];
    }
    let space = if f == "color" { a.first()?.ident()? } else { "" };
    let t: Vec<&Tok> = a.iter().skip((f == "color") as usize).filter(|t| !matches!(t, Tok::Comma | Tok::Slash)).collect();
    // A number, or a part of `full`.
    let n = |i: usize, full: f32| -> Option<f32> {
        match t.get(i)? {
            Tok::Num(v) => Some(*v),
            Tok::Pct(v) => Some(v * full),
            Tok::Dim(v, Unit::Deg) => Some(*v),
            Tok::Ident(n) if &**n == "none" => Some(0.0),
            t @ Tok::Func(..) => super::style::plain_number(t, full),
            _ => None,
        }
    };
    let alpha = if t.len() > 3 { n(3, 1.0)?.clamp(0.0, 1.0) } else { 1.0 };
    let part = |i: usize| n(i, 100.0).map(|v| (v / 100.0).clamp(0.0, 1.0));
    let c = match f {
        "rgb" | "rgba" => [n(0, 255.0)? / 255.0, n(1, 255.0)? / 255.0, n(2, 255.0)? / 255.0],
        "hsl" | "hsla" => hsl(n(0, 360.0)?, part(1)?, part(2)?),
        "hwb" => {
            let (w, b) = (part(1)?, part(2)?);
            if w + b >= 1.0 { [w / (w + b); 3] } else { hsl(n(0, 360.0)?, 1.0, 0.5).map(|v| v * (1.0 - w - b) + w) }
        }
        "lab" => lab(n(0, 100.0)?, n(1, 125.0)?, n(2, 125.0)?),
        "lch" => {
            let (c, h) = (n(1, 150.0)?, n(2, 360.0)?.to_radians());
            lab(n(0, 100.0)?, c * h.cos(), c * h.sin())
        }
        "oklab" => oklab(n(0, 1.0)?, n(1, 0.4)?, n(2, 0.4)?),
        "oklch" => {
            let (c, h) = (n(1, 0.4)?, n(2, 360.0)?.to_radians());
            oklab(n(0, 1.0)?, c * h.cos(), c * h.sin())
        }
        "color" => {
            let c = [n(0, 1.0)?, n(1, 1.0)?, n(2, 1.0)?];
            match space {
                "srgb-linear" => c.map(gamma),
                "display-p3" => {
                    let [r, g, b] = c.map(linear);
                    [1.2249402 * r - 0.2249402 * g, -0.0420569 * r + 1.0420571 * g, -0.0196376 * r - 0.0786361 * g + 1.0982735 * b].map(gamma)
                }
                _ => c,
            }
        }
        _ => return None,
    };
    let c = c.map(|v| byte(v * 255.0));
    Some([c[0], c[1], c[2], byte(alpha * 255.0)])
}

#[cfg(test)]
mod tests {
    use super::super::css::tokens;
    use super::*;

    #[test]
    fn colours() {
        let c = |s: &str| parse(&tokens(s)[0], [1, 2, 3, 255]).unwrap();
        assert_eq!(c("#fa08"), [255, 170, 0, 136]);
        assert_eq!(c("RebeccaPurple"), [102, 51, 153, 255]);
        assert_eq!(c("rgb(255 0 0 / 50%)"), [255, 0, 0, 128]);
        assert_eq!(c("rgba(0,128,255,.5)"), [0, 128, 255, 128]);
        assert_eq!(c("hsl(120, 100%, 25%)"), [0, 128, 0, 255]);
        assert_eq!(c("hwb(0 50% 0%)"), [255, 128, 128, 255]);
        assert_eq!(c("color-mix(in srgb, red, blue)"), [128, 0, 128, 255]);
        assert_eq!(c("currentColor"), [1, 2, 3, 255]);
        let near = |a: Color, b: Color| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1);
        assert!(near(c("oklch(62.8% 0.2577 29.23)"), [255, 0, 0, 255]), "{:?}", c("oklch(62.8% 0.2577 29.23)"));
        assert!(near(c("lab(54.29 80.8 69.89)"), [255, 0, 0, 255]), "{:?}", c("lab(54.29 80.8 69.89)"));
    }
}
