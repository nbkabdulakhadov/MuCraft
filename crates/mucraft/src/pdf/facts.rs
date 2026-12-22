//! What kind of file a document is.

use super::document::Document;
use super::lexer::{Lexer, Token};
use super::{flatten, forms};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts {
    /// It has a structure for screen readers.
    pub tagged: bool,
    /// Its first page can be shown before the rest is there.
    pub linearized: bool,
    /// It has fields to fill.
    pub form: bool,
    /// Somebody has signed it.
    pub signed: bool,
}

pub fn of(doc: &Document) -> Facts {
    let c = doc.catalog();
    let tagged = doc.dict_get(&c, b"MarkInfo").as_dict().is_some_and(|m| doc.dict_get(m, b"Marked").as_bool() == Some(true)) && doc.dict_get(&c, b"StructTreeRoot").as_dict().is_some();
    Facts { tagged, linearized: linearized(doc.data()), form: !forms::fields(doc).is_empty(), signed: flatten::is_signed(doc) }
}

/// Whether the first object says so, and that of this very file: one that
/// has been added to no longer is.
fn linearized(d: &[u8]) -> bool {
    let mut lex = Lexer::new(&d[..d.len().min(2048)]);
    let (mut name, mut length) = (false, None);
    for _ in 0..200 {
        match lex.next_token() {
            Token::Name(n) if &*n == b"Linearized" => name = true,
            Token::Name(n) if &*n == b"L" => {
                if let Token::Int(v) = lex.next_token() {
                    length = Some(v);
                }
            }
            Token::DictClose | Token::Eof => break,
            _ => {}
        }
    }
    name && length == Some(d.len() as i64)
}
