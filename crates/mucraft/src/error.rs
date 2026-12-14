//! Error type used throughout MuCraft.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Malformed file syntax that could not be recovered from.
    Syntax(String),
    /// I/O failure while reading the file.
    Io(String),
    /// The document is encrypted and the supplied password was not accepted.
    Password,
    /// A feature that MuCraft does not (yet) implement.
    Unsupported(String),
    /// A page index out of range.
    PageRange(usize),
    /// Anything else.
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax(s) => write!(f, "syntax error: {s}"),
            Error::Io(s) => write!(f, "i/o error: {s}"),
            Error::Password => write!(f, "invalid password"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
            Error::PageRange(n) => write!(f, "page {n} out of range"),
            Error::Other(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Shorthand for building a syntax error.
pub(crate) fn syntax<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Syntax(msg.into()))
}
