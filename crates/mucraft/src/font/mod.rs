//! Font programs (TrueType/OpenType, CFF, Type 1), encodings, CMaps, AFM.

pub mod afm;
pub mod builtin;
pub mod cff;
pub mod cmap;
mod compose;
pub mod data;
pub mod encodings;
pub mod glyph_order;
pub mod glyphlist;
mod indic;
pub mod otl;
pub mod outline;
pub mod sfnt;
pub mod shape;
pub mod std_strings;
pub mod subset;
pub mod type1;
pub mod vary;
pub mod woff;
mod woff2;
