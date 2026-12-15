// From craft-libs (crates/drawingml), Copyright (c) 2026 ArtCraft Team and
// the craft-libs contributors, MIT licence; see THIRD_PARTY.md.

use super::builder::vis;
use super::{BezPath, Point, Rect, Vec2};

/// How a sub-path is filled. `Lighten`/`Darken` variants shade the shape's fill (3-D looking faces).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillMode {
    Norm,
    None,
    Lighten,
    LightenLess,
    Darken,
    DarkenLess,
}

#[derive(Clone, Debug)]
pub struct SubPath {
    pub path: BezPath,
    pub fill: FillMode,
    pub stroke: bool,
    /// Even-odd fill (holes in donuts and frames).
    pub even_odd: bool,
}

/// A draggable adjust handle (the yellow dot). `pos = origin + dir * value`; dragging projects
/// the pointer onto `dir`. An `angle` handle instead measures the pointer's angle about `origin`
/// (1/60 000 degree, y down, 0° at +x).
#[derive(Clone, Debug, PartialEq)]
pub struct Handle {
    pub index: usize,
    pub pos: Point,
    pub origin: Point,
    pub dir: Vec2,
    pub min: f64,
    pub max: f64,
    pub angle: bool,
}

impl Handle {
    pub(super) fn new(index: usize, origin: Point, dir: Vec2, value: f64, min: f64, max: f64) -> Self {
        Handle { index, pos: origin + dir * value, origin, dir, min, max, angle: false }
    }
    /// An angle handle on the `rx`×`ry` ellipse around `center` at visual angle `value`.
    pub(super) fn angle(index: usize, center: Point, rx: f64, ry: f64, value: f64) -> Self {
        let t = vis(value / 60000.0, rx, ry).to_radians();
        let pos = Point::new(center.x + rx * t.cos(), center.y + ry * t.sin());
        Handle { index, pos, origin: center, dir: Vec2::ZERO, min: 0.0, max: 21600000.0, angle: true }
    }
    /// The adjust value for a pointer at `p` (shape-local space).
    pub fn value_at(&self, p: Point) -> f64 {
        if self.angle {
            let d = p - self.origin;
            if !(d.x.is_finite() && d.y.is_finite()) || d.hypot() < 1e-9 {
                return self.min;
            }
            let v = (d.y.atan2(d.x).to_degrees().rem_euclid(360.0) * 60000.0).round();
            return if v >= self.max { self.min } else { v };
        }
        let l2 = self.dir.hypot2();
        if l2 < 1e-18 {
            return self.min;
        }
        let v = (p - self.origin).dot(self.dir) / l2;
        if !v.is_finite() {
            return self.min;
        }
        v.clamp(self.min.min(self.max), self.max.max(self.min)).round()
    }
}

#[derive(Clone, Debug)]
pub struct Geometry {
    pub paths: Vec<SubPath>,
    /// Where text goes, in shape-local space.
    pub text_rect: Rect,
    pub handles: Vec<Handle>,
    /// Connector glue points, shape-local.
    pub sites: Vec<Point>,
}

impl Geometry {
    /// The union outline used for hit testing and selection (all filled or stroked sub-paths).
    pub fn outline(&self) -> BezPath {
        let mut p = BezPath::new();
        for s in &self.paths {
            p.extend(s.path.iter());
        }
        p
    }
    /// Whether nothing is filled (lines, connectors, arcs, brackets).
    pub fn is_open(&self) -> bool {
        self.paths.iter().all(|s| s.fill == FillMode::None)
    }
}

pub struct PresetInfo {
    pub name: &'static str,
    /// Default adjust values.
    pub defaults: &'static [f64],
}

macro_rules! p {
    ($n:literal, [$($d:expr),*]) => {
        PresetInfo { name: $n, defaults: &[$($d as f64),*] }
    };
}

/// Every preset we generate, in gallery order.
pub static CATALOG: &[PresetInfo] = &[
    p!("line", []),
    p!("straightConnector1", []),
    p!("bentConnector3", [50000]),
    p!("curvedConnector3", [50000]),
    p!("bentConnector2", []),
    p!("lineInv", []),
    p!("rect", []),
    p!("roundRect", [16667]),
    p!("snip1Rect", [16667]),
    p!("snip2SameRect", [16667, 0]),
    p!("snip2DiagRect", [0, 16667]),
    p!("snipRoundRect", [16667, 16667]),
    p!("round1Rect", [16667]),
    p!("round2SameRect", [16667, 0]),
    p!("round2DiagRect", [16667, 0]),
    p!("textBox", []),
    p!("ellipse", []),
    p!("triangle", [50000]),
    p!("rtTriangle", []),
    p!("parallelogram", [25000]),
    p!("trapezoid", [25000]),
    p!("nonIsoscelesTrapezoid", [25000, 25000]),
    p!("diamond", []),
    p!("pentagon", []),
    p!("hexagon", [25000]),
    p!("heptagon", []),
    p!("octagon", [29289]),
    p!("decagon", []),
    p!("dodecagon", []),
    p!("pie", [0, 16200000]),
    p!("pieWedge", []),
    p!("chord", [2700000, 16200000]),
    p!("teardrop", [100000]),
    p!("frame", [12500]),
    p!("cornerTabs", []),
    p!("squareTabs", []),
    p!("plaqueTabs", []),
    p!("halfFrame", [33333, 33333]),
    p!("corner", [50000, 50000]),
    p!("diagStripe", [50000]),
    p!("plus", [25000]),
    p!("plaque", [16667]),
    p!("can", [25000]),
    p!("cube", [25000]),
    p!("bevel", [12500]),
    p!("donut", [25000]),
    p!("noSmoking", [18750]),
    p!("blockArc", [10800000, 0, 25000]),
    p!("foldedCorner", [16667]),
    p!("smileyFace", [4653]),
    p!("heart", []),
    p!("lightningBolt", []),
    p!("sun", [25000]),
    p!("moon", [50000]),
    p!("cloud", []),
    p!("gear6", [15000, 3526]),
    p!("gear9", [10000, 1763]),
    p!("funnel", []),
    p!("arc", [16200000, 0]),
    p!("bracketPair", [16667]),
    p!("bracePair", [8333]),
    p!("leftBracket", [8333]),
    p!("rightBracket", [8333]),
    p!("leftBrace", [8333, 50000]),
    p!("rightBrace", [8333, 50000]),
    p!("chartX", []),
    p!("chartStar", []),
    p!("chartPlus", []),
    p!("rightArrow", [50000, 50000]),
    p!("leftArrow", [50000, 50000]),
    p!("upArrow", [50000, 50000]),
    p!("downArrow", [50000, 50000]),
    p!("leftRightArrow", [50000, 50000]),
    p!("upDownArrow", [50000, 50000]),
    p!("quadArrow", [22500, 22500, 22500]),
    p!("leftRightUpArrow", [25000, 25000, 25000]),
    p!("bentArrow", [25000, 25000, 25000, 43750]),
    p!("uturnArrow", [25000, 25000, 25000, 43750, 75000]),
    p!("curvedRightArrow", [25000, 50000, 25000]),
    p!("curvedLeftArrow", [25000, 50000, 25000]),
    p!("curvedUpArrow", [25000, 50000, 25000]),
    p!("curvedDownArrow", [25000, 50000, 25000]),
    p!("leftUpArrow", [25000, 25000, 25000]),
    p!("bentUpArrow", [25000, 25000, 25000]),
    p!("stripedRightArrow", [50000, 50000]),
    p!("notchedRightArrow", [50000, 50000]),
    p!("homePlate", [50000]),
    p!("chevron", [50000]),
    p!("circularArrow", [12500, 1142319, 20457681, 10800000, 12500]),
    p!("leftCircularArrow", [12500, -1142319, 1142319, 10800000, 12500]),
    p!("leftRightCircularArrow", [12500, 1142319, 20457681, 11942319, 12500]),
    p!("swooshArrow", [25000, 16667]),
    p!("rightArrowCallout", [25000, 25000, 25000, 64977]),
    p!("downArrowCallout", [25000, 25000, 25000, 64977]),
    p!("leftArrowCallout", [25000, 25000, 25000, 64977]),
    p!("upArrowCallout", [25000, 25000, 25000, 64977]),
    p!("leftRightArrowCallout", [25000, 25000, 25000, 48123]),
    p!("upDownArrowCallout", [25000, 25000, 25000, 48123]),
    p!("quadArrowCallout", [18515, 18515, 18515, 48123]),
    p!("mathPlus", [23520]),
    p!("mathMinus", [23520]),
    p!("mathMultiply", [23520]),
    p!("mathDivide", [23520, 5880, 11760]),
    p!("mathEqual", [23520, 11760]),
    p!("mathNotEqual", [23520, 6600000, 11760]),
    p!("flowChartProcess", []),
    p!("flowChartAlternateProcess", []),
    p!("flowChartDecision", []),
    p!("flowChartInputOutput", []),
    p!("flowChartPredefinedProcess", []),
    p!("flowChartInternalStorage", []),
    p!("flowChartDocument", []),
    p!("flowChartMultidocument", []),
    p!("flowChartTerminator", []),
    p!("flowChartPreparation", []),
    p!("flowChartManualInput", []),
    p!("flowChartManualOperation", []),
    p!("flowChartConnector", []),
    p!("flowChartOffpageConnector", []),
    p!("flowChartPunchedCard", []),
    p!("flowChartPunchedTape", []),
    p!("flowChartSummingJunction", []),
    p!("flowChartOr", []),
    p!("flowChartCollate", []),
    p!("flowChartSort", []),
    p!("flowChartExtract", []),
    p!("flowChartMerge", []),
    p!("flowChartOnlineStorage", []),
    p!("flowChartDelay", []),
    p!("flowChartMagneticTape", []),
    p!("flowChartMagneticDisk", []),
    p!("flowChartMagneticDrum", []),
    p!("flowChartDisplay", []),
    p!("flowChartOfflineStorage", []),
    p!("irregularSeal1", []),
    p!("irregularSeal2", []),
    p!("star4", [12500]),
    p!("star5", [19098]),
    p!("star6", [28868]),
    p!("star7", [34601]),
    p!("star8", [37500]),
    p!("star10", [42533]),
    p!("star12", [37500]),
    p!("star16", [37500]),
    p!("star24", [37500]),
    p!("star32", [37500]),
    p!("ribbon2", [16667, 50000]),
    p!("ribbon", [16667, 50000]),
    p!("ellipseRibbon2", [25000, 50000, 12500]),
    p!("ellipseRibbon", [25000, 50000, 12500]),
    p!("leftRightRibbon", [50000, 50000, 16667]),
    p!("verticalScroll", [12500]),
    p!("horizontalScroll", [12500]),
    p!("wave", [12500, 0]),
    p!("doubleWave", [6250, 0]),
    p!("wedgeRectCallout", [-20833, 62500]),
    p!("wedgeRoundRectCallout", [-20833, 62500, 16667]),
    p!("wedgeEllipseCallout", [-20833, 62500]),
    p!("cloudCallout", [-20833, 62500]),
    p!("borderCallout1", [18750, -8333, 112500, -38333]),
    p!("borderCallout2", [18750, -8333, 18750, -16667, 112500, -46667]),
    p!("borderCallout3", [18750, -8333, 18750, -16667, 100000, -16667, 112963, -8333]),
    p!("accentCallout1", [18750, -8333, 112500, -38333]),
    p!("accentCallout2", [18750, -8333, 18750, -16667, 112500, -46667]),
    p!("accentCallout3", [18750, -8333, 18750, -16667, 100000, -16667, 112963, -8333]),
    p!("callout1", [18750, -8333, 112500, -38333]),
    p!("callout2", [18750, -8333, 18750, -16667, 112500, -46667]),
    p!("callout3", [18750, -8333, 18750, -16667, 100000, -16667, 112963, -8333]),
    p!("accentBorderCallout1", [18750, -8333, 112500, -38333]),
    p!("accentBorderCallout2", [18750, -8333, 18750, -16667, 112500, -46667]),
    p!("accentBorderCallout3", [18750, -8333, 18750, -16667, 100000, -16667, 112963, -8333]),
    p!("actionButtonBackPrevious", []),
    p!("actionButtonForwardNext", []),
    p!("actionButtonBeginning", []),
    p!("actionButtonEnd", []),
    p!("actionButtonHome", []),
    p!("actionButtonInformation", []),
    p!("actionButtonReturn", []),
    p!("actionButtonMovie", []),
    p!("actionButtonDocument", []),
    p!("actionButtonSound", []),
    p!("actionButtonHelp", []),
    p!("actionButtonBlank", []),
];

pub fn info(name: &str) -> Option<&'static PresetInfo> {
    CATALOG.iter().find(|p| p.name == name)
}

/// Adjust-value defaults of presets we draw but don't offer in the gallery: PowerPoint routes
/// connectors with them, and a file may give some of the values and rely on these for the rest
/// (ECMA-376 presetShapeDefinitions).
static UNLISTED_DEFAULTS: &[(&str, &[f64])] = &[
    ("bentConnector4", &[50000.0, 50000.0]),
    ("bentConnector5", &[50000.0, 50000.0, 50000.0]),
    ("curvedConnector4", &[50000.0, 50000.0]),
    ("curvedConnector5", &[50000.0, 50000.0, 50000.0]),
];

/// The adjust values preset `name` takes when a file or the user gives none: its gallery entry's,
/// or for a preset outside the gallery the spec's. Empty for a preset without adjust values.
pub fn adjust_defaults(name: &str) -> &'static [f64] {
    info(name).map(|i| i.defaults).or_else(|| UNLISTED_DEFAULTS.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)).unwrap_or(&[])
}

/// Whether PowerPoint joins this preset's outline with sharp (miter) corners when the line names
/// no join (it rounds them otherwise). Observed per preset on its export: the plus, the right,
/// up and down block arrows (not the left one), chevrons, stars from five points up, the
/// equation shapes, curved ribbons and the action buttons are mitred.
pub fn mitred_by_default(name: &str) -> bool {
    matches!(
        name,
        "plus"
            | "rightArrow"
            | "upArrow"
            | "downArrow"
            | "upDownArrow"
            | "leftUpArrow"
            | "bentUpArrow"
            | "stripedRightArrow"
            | "notchedRightArrow"
            | "chevron"
            | "leftArrowCallout"
            | "leftRightArrowCallout"
            | "upDownArrowCallout"
            | "quadArrowCallout"
            | "mathPlus"
            | "mathMinus"
            | "mathMultiply"
            | "mathEqual"
            | "mathNotEqual"
            | "star5"
            | "star6"
            | "star8"
            | "star10"
            | "star12"
            | "star16"
            | "star24"
            | "star32"
            | "ellipseRibbon"
            | "ellipseRibbon2"
    ) || name.starts_with("actionButton")
}

pub fn is_line_like(name: &str) -> bool {
    matches!(name, "line" | "straightConnector1" | "bentConnector2" | "bentConnector3" | "curvedConnector3" | "arc")
        || name.starts_with("bentConnector")
        || name.starts_with("curvedConnector")
}
