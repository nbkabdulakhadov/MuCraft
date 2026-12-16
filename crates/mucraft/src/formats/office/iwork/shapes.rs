//! Outlines of the shapes that iWork knows by a few numbers.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::fmt::Write;

/// Control points of a quarter of a circle.
const K: f32 = 0.447_715_2;

pub fn rounded(w: f32, h: f32, r: f32) -> String {
    let r = r.clamp(0.0, w.min(h) / 2.0);
    let k = r * K;
    format!(
        "M {r} 0 L {a} 0 C {b} 0 {w} {k} {w} {r} L {w} {c} C {w} {d} {b} {h} {a} {h} L {r} {h} C {k} {h} 0 {d} 0 {c} L 0 {r} C 0 {k} {k} 0 {r} 0 Z",
        a = w - r,
        b = w - k,
        c = h - r,
        d = h - k
    )
}

fn closed(points: impl Iterator<Item = (f32, f32)>) -> String {
    let mut s = String::new();
    for (i, p) in points.enumerate() {
        let _ = write!(s, "{} {} {} ", if i == 0 { 'M' } else { 'L' }, p.0, p.1);
    }
    s.push('Z');
    s
}

pub fn polygon(w: f32, h: f32, sides: usize) -> String {
    let n = sides.clamp(3, 200);
    closed((0..n).map(|i| {
        let a = i as f32 / n as f32 * TAU - FRAC_PI_2;
        (w / 2.0 * (1.0 + a.cos()), h / 2.0 * (1.0 + a.sin()))
    }))
}

/// `inner`: how far the inner points are from the centre, as a share.
pub fn star(w: f32, h: f32, points: usize, inner: f32) -> String {
    let n = points.clamp(3, 100) * 2;
    closed((0..n).map(|i| {
        let a = i as f32 / n as f32 * TAU - FRAC_PI_2;
        let r = if i % 2 == 0 { 1.0 } else { inner.clamp(0.01, 1.0) };
        (w / 2.0 * (1.0 + r * a.cos()), h / 2.0 * (1.0 + r * a.sin()))
    }))
}

/// `x` and `y`: the corner that is cut out at the top left.
pub fn plus(w: f32, h: f32, x: f32, y: f32) -> String {
    let (x, y) = (x.clamp(0.0, w / 2.0), y.clamp(0.0, h / 2.0));
    closed([(x, 0.0), (w - x, 0.0), (w - x, y), (w, y), (w, h - y), (w - x, h - y), (w - x, h), (x, h), (x, h - y), (0.0, h - y), (0.0, y), (x, y)].into_iter())
}

/// An arrow to the right: where its head begins, and the top of its shaft.
pub fn arrow(w: f32, h: f32, x: f32, y: f32, both: bool, left: bool) -> String {
    let (x, y) = (x.clamp(0.0, w), y.clamp(0.0, h / 2.0));
    let p: Vec<(f32, f32)> = if both {
        let x = x.min(w / 2.0);
        vec![(0.0, h / 2.0), (x, 0.0), (x, y), (w - x, y), (w - x, 0.0), (w, h / 2.0), (w - x, h), (w - x, h - y), (x, h - y), (x, h)]
    } else {
        vec![(0.0, y), (x, y), (x, 0.0), (w, h / 2.0), (x, h), (x, h - y), (0.0, h - y)]
    };
    closed(p.into_iter().map(|p| if left { (w - p.0, p.1) } else { p }))
}

/// A speech bubble whose tail goes to a point.
pub fn callout(w: f32, h: f32, corner: f32, tail: (f32, f32), size: f32) -> String {
    let (cx, cy) = (w / 2.0, h / 2.0);
    let body = rounded(w, h, corner);
    let (dx, dy) = (tail.0 - cx, tail.1 - cy);
    let len = dx.hypot(dy);
    if len < 1.0 || (0.0..=w).contains(&tail.0) && (0.0..=h).contains(&tail.1) {
        return body;
    }
    // Where the line to the point leaves the box.
    let t = (cx / dx.abs().max(1e-3)).min(cy / dy.abs().max(1e-3));
    let (x, y) = (cx + dx * t, cy + dy * t);
    let half = (size / 2.0).clamp(2.0, w.min(h) / 2.0);
    let (nx, ny) = if (x - 0.0).abs() < 0.5 || (x - w).abs() < 0.5 { (0.0, half) } else { (half, 0.0) };
    format!("{body} M {} {} L {} {} L {} {} Z", x - nx - dx / len, y - ny - dy / len, tail.0, tail.1, x + nx - dx / len, y + ny - dy / len)
}

/// An arrow without a shaft; `x`: the share that its point takes.
pub fn chevron(w: f32, h: f32, x: f32) -> String {
    let x = w * x.clamp(0.0, 1.0);
    closed([(0.0, 0.0), (w - x, 0.0), (w, h / 2.0), (w - x, h), (0.0, h), (x, h / 2.0)].into_iter())
}
