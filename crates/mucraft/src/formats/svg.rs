//! SVG documents (placeholder, implemented in a later step).
use super::PagedDocument;
use crate::error::{Error, Result};
pub struct SvgDocument;
impl SvgDocument {
    pub fn parse(_d: &[u8]) -> Result<Box<dyn PagedDocument>> {
        Err(Error::Unsupported("SVG".into()))
    }
}
