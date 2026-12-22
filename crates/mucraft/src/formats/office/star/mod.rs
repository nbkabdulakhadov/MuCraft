//! Documents of StarOffice 3 to 5: streams of records in a compound file,
//! with the attributes and styles in a stream of their own.

mod calc;
mod draw;
mod math;
mod pool;
mod writer;

pub use math::math;

use super::cfb::Cfb;
use super::package::Package;

/// A text of StarWriter.
pub fn writer(c: &Cfb) -> Option<Package> {
    writer::read(&c.stream("StarWriterDocument")?, &c.stream("SfxStyleSheets").unwrap_or_default(), &c.stream("SwPageStyleSheets").unwrap_or_default())
}

/// A spreadsheet of StarCalc.
pub fn calc(c: &Cfb) -> Option<Package> {
    calc::read(&c.stream("StarCalcDocument")?, &c.stream("SfxStyleSheets").unwrap_or_default())
}

/// A drawing of StarDraw, or slides of StarImpress.
pub fn draw(c: &Cfb) -> Option<Package> {
    draw::read(&c.stream("StarDrawDocument3")?, &c.stream("SfxStyleSheets").unwrap_or_default())
}
