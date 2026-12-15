//! Presentations and drawings.

use super::super::dom::El;
use super::super::package::Package;
use super::Odf;
use crate::error::{Error, Result};

pub fn read(_o: &Odf, _body: El, _info: (String, String)) -> Result<Package> {
    Err(Error::Unsupported("presentation".into()))
}
