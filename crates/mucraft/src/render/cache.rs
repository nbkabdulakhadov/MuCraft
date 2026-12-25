//! Per-document resource caches (fonts, images, glyph bitmaps).

use super::font::PdfFont;
use super::image::Image;
use crate::pdf::object::ObjRef;
use crate::util::FxHashMap;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A rasterized glyph: coverage bitmap positioned relative to the integer
/// pixel containing the glyph origin.
pub struct GlyphBitmap {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font: usize,
    pub gid: u32,
    /// Quantised 2x2 matrix (1/256 px units) and sub-pixel offsets (1/4 px).
    pub m: [i32; 4],
    pub sub: (u8, u8),
}

#[derive(Default)]
pub struct DocCaches {
    pub fonts: Mutex<HashMap<ObjRef, Option<Arc<PdfFont>>>>,
    /// Fonts that are no objects of their own, by what is written of them.
    pub written_fonts: Mutex<HashMap<Vec<u8>, Option<Arc<PdfFont>>>>,
    pub images: Mutex<HashMap<(ObjRef, u32), Option<Arc<Image>>>>,
    pub image_bytes: Mutex<usize>,
    /// The images that were drawn once: they are kept when they are drawn
    /// again.
    pub images_seen: Mutex<std::collections::HashSet<(ObjRef, u32)>>,
    /// What could not be read, for whoever asks.
    pub warnings: Mutex<Vec<String>>,
    pub icc: Mutex<HashMap<ObjRef, Option<Arc<super::icc::IccTransform>>>>,
    pub output_intent: std::sync::OnceLock<Option<super::colorspace::OutputIntent>>,
    pub glyphs: [Mutex<GlyphCache>; GLYPH_SHARDS],
}

pub const GLYPH_SHARDS: usize = 16;

impl DocCaches {
    /// Shard holding `k` (spreads lock contention across render threads).
    pub fn glyph_shard(&self, k: &GlyphKey) -> &Mutex<GlyphCache> {
        let h = (k.font as u32).wrapping_mul(0x9E37_79B9) ^ k.gid.wrapping_mul(0x85EB_CA6B) ^ (k.m[0] as u32).wrapping_mul(0xC2B2_AE35) ^ ((k.sub.0 as u32) << 3 | k.sub.1 as u32);
        &self.glyphs[(h >> 28) as usize % GLYPH_SHARDS]
    }
}

#[derive(Default)]
pub struct GlyphCache {
    pub map: FxHashMap<GlyphKey, Option<Arc<GlyphBitmap>>>,
    pub bytes: usize,
}

pub const GLYPH_CACHE_LIMIT: usize = (64 << 20) / GLYPH_SHARDS;
pub const IMAGE_CACHE_LIMIT: usize = 256 << 20;

impl GlyphCache {
    pub fn get(&self, k: &GlyphKey) -> Option<Option<Arc<GlyphBitmap>>> {
        self.map.get(k).cloned()
    }

    pub fn insert(&mut self, k: GlyphKey, v: Option<Arc<GlyphBitmap>>) {
        let sz = v.as_ref().map(|g| g.data.len() + 48).unwrap_or(16);
        if self.bytes + sz > GLYPH_CACHE_LIMIT {
            self.map.clear();
            self.bytes = 0;
        }
        self.bytes += sz;
        self.map.insert(k, v);
    }
}
