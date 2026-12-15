//! Outlines of DrawingML's preset shapes (`rect`, `roundRect`,
//! `rightArrow`, …) for any size and adjust values.
//!
//! The shapes are those of craft-libs' `craft-drawingml` (MIT), where every
//! outline was constructed anew; `geo` stands in for the geometry crate they
//! were written against. What only an editor needs (handles, connection
//! sites) is computed but not used here.
#![allow(dead_code)]

mod build;
mod builder;
mod catalog;
mod extra;
pub mod geo;
mod shapes;

use builder::{corner_rect, fill, fill_eo, fill_only, mid_sites, orient, shade, simple, stroke_only, vis, Corner, Dir, Pb};
use geo::{Arc, BezPath, Point, Rect, Vec2};

pub use build::build;
use catalog::Handle;
pub use catalog::{is_line_like, FillMode, Geometry};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shape_has_an_outline() {
        for p in catalog::CATALOG {
            for (w, h) in [(100.0, 60.0), (30.0, 200.0), (0.0, 10.0), (1.0, 1.0)] {
                let g = build(p.name, w, h, &[]).unwrap_or_else(|| panic!("{}", p.name));
                assert!(!g.paths.is_empty(), "{}", p.name);
                let finite = |p: &Point| p.x.is_finite() && p.y.is_finite();
                assert!(g.paths.iter().flat_map(|s| s.path.points()).all(|p| finite(&p)), "{} {w}x{h}", p.name);
            }
        }
        assert!(build("noSuchShape", 1.0, 1.0, &[]).is_none());
    }
}
