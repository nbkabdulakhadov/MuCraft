//! Documents of StarOffice 3 to 5: streams of records in a compound file,
//! with the attributes and styles in a stream of their own.

mod calc;
mod pool;
mod writer;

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
