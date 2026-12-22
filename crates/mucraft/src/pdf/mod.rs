//! PDF file structure: objects, parsing, cross references, documents, pages.

pub mod acrobat;
pub mod copy;
pub mod document;
pub mod edit;
pub mod extract;
pub mod files;
pub mod flatten;
pub mod forms;
pub mod incremental;
pub mod javascript;
pub mod lexer;
pub mod linearize;
pub mod object;
pub mod overlay;
pub mod page;
pub mod pages;
pub mod parser;
pub mod protect;
pub mod redact;
pub mod show;
pub mod shrink;
pub mod sign;
pub mod signature;
pub mod stream;
pub mod writer;
pub mod xref;
