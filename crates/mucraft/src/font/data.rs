//! The bytes of font files.

pub use crate::util::data::Data as FontData;
use std::io;
use std::path::Path;

/// An installed font file, or one of the program: the paths of
/// [`super::builtin`] work, too.
pub fn open(path: &Path) -> io::Result<FontData> {
    super::builtin::open(path).map_or_else(|| FontData::map(path), Ok)
}
