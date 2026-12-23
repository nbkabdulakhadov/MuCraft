//! # MuCraft
//!
//! A fast, clean-room, MIT-licensed PDF library written in Rust: parsing
//! (including damaged files and encryption), rendering with anti-aliasing,
//! and text extraction.
//!
//! ```no_run
//! let doc = mucraft::Document::open("file.pdf").unwrap();
//! let page = doc.page(0).unwrap();
//! let pix = mucraft::render::render_page(&page, &mucraft::RenderOptions { zoom: 2.0, ..Default::default() }).unwrap();
//! let png = mucraft::codec::png::encode_png(pix.w as u32, pix.h as u32, 3, &pix.to_rgb(), 6);
//! std::fs::write("page.png", png).unwrap();
//! ```

pub mod codec;
pub mod crypt;
pub mod ecma;
pub mod error;
pub mod filter;
pub mod font;
pub mod formats;
pub mod geom;
pub mod js;
pub mod ops;
pub mod output;
pub mod pdf;
pub mod raster;
pub mod render;
pub mod script;
pub mod serve;
pub mod text;
pub mod util;

pub use error::{Error, Result};
pub use formats::{AnyDocument, Flow};
pub use geom::{IRect, Matrix, Point, Rect};
pub use pdf::document::Document;
pub use pdf::page::Page;
pub use raster::pixmap::Pixmap;
pub use render::RenderOptions;
pub use util::Watch;
