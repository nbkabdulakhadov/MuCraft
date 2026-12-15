//! Formulas.

use super::super::dom::El;
use super::super::word::Chars;
use super::Odf;
use crate::error::{Error, Result};
use crate::formats::PagedDocument;

pub fn open(_e: El, _info: (String, String)) -> Result<Box<dyn PagedDocument>> {
    Err(Error::Unsupported("formula".into()))
}

pub fn of_object(_o: &Odf, _e: El, _c: &Chars) -> Option<String> {
    None
}
