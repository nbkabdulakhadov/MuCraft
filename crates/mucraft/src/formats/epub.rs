//! Placeholder, implemented in a later step.
use super::zip::Zip;
use super::PagedDocument;
use crate::error::{Error, Result};
pub struct EpubDocument;
impl EpubDocument {
    pub fn open(_z: Zip) -> Result<Box<dyn PagedDocument>> {
        Err(Error::Unsupported("epub".into()))
    }
}
