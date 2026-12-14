//! Page access: boxes, rotation, content streams, resources.

use super::document::{Document, PageNode};
use super::object::{Dict, Object};
use crate::geom::{Matrix, Rect};
use std::sync::Arc;

#[derive(Clone)]
pub struct Page {
    pub doc: Document,
    pub index: usize,
    pub node: PageNode,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Page({})", self.index)
    }
}

impl Page {
    pub(crate) fn new(doc: Document, index: usize, node: PageNode) -> Self {
        Page { doc, index, node }
    }

    pub fn dict(&self) -> &Arc<Dict> {
        &self.node.dict
    }

    /// MediaBox in default user space (falls back to US Letter).
    pub fn media_box(&self) -> Rect {
        let r = self.node.media_box.as_ref().and_then(|o| self.doc.rect(o)).filter(|r| !r.is_empty());
        r.unwrap_or(Rect::new(0.0, 0.0, 612.0, 792.0))
    }

    /// CropBox clipped to the MediaBox.
    pub fn crop_box(&self) -> Rect {
        let mb = self.media_box();
        match self.node.crop_box.as_ref().and_then(|o| self.doc.rect(o)) {
            Some(cb) => {
                let r = cb.intersect(&mb);
                if r.is_empty() {
                    mb
                } else {
                    r
                }
            }
            None => mb,
        }
    }

    /// Effective rotation, normalised to 0/90/180/270.
    pub fn rotation(&self) -> i32 {
        let r = (self.node.rotate % 360 + 360) % 360;
        ((r + 45) / 90 * 90 % 360) as i32
    }

    /// UserUnit scale (PDF 1.6).
    pub fn user_unit(&self) -> f32 {
        self.doc.dict_get_f32(&self.node.dict, b"UserUnit").filter(|u| *u > 0.0).unwrap_or(1.0)
    }

    /// Transform from PDF user space to an unscaled, y-down, rotated page
    /// space whose top-left corner is (0,0) (like MuPDF's page ctm).
    pub fn base_transform(&self) -> Matrix {
        let cb = self.crop_box();
        let uu = self.user_unit();
        // Flip y and move the crop box to the origin.
        let flip = Matrix::new(uu, 0.0, 0.0, -uu, -cb.x0 * uu, cb.y1 * uu);
        let rot = Matrix::rotate(self.rotation() as f32);
        let m = flip.concat(&rot);
        // Translate so the rotated box starts at (0,0).
        let b = m.transform_rect(&cb);
        m.concat(&Matrix::translate(-b.x0, -b.y0))
    }

    /// Page bounds after rotation, in points (y-down).
    pub fn bounds(&self) -> Rect {
        let m = self.base_transform();
        let b = m.transform_rect(&self.crop_box());
        Rect::new(0.0, 0.0, b.width(), b.height())
    }

    /// Size in points (width, height) after rotation.
    pub fn size(&self) -> (f32, f32) {
        let b = self.bounds();
        (b.width(), b.height())
    }

    pub fn resources(&self) -> Option<Arc<Dict>> {
        let r = self.doc.resolve(self.node.resources.as_ref()?);
        match r {
            Object::Dict(d) => Some(d),
            _ => None,
        }
    }

    /// Concatenated, decoded content streams.
    pub fn contents(&self) -> Vec<u8> {
        let c = self.doc.dict_get(&self.node.dict, b"Contents");
        let mut out = Vec::new();
        match &c {
            Object::Stream(s) => {
                if let Ok(d) = self.doc.decode_stream(s) {
                    out = d;
                }
            }
            Object::Array(a) => {
                for item in a.iter() {
                    let o = self.doc.resolve(item);
                    if let Some(s) = o.as_stream() {
                        if let Ok(d) = self.doc.decode_stream(s) {
                            out.extend_from_slice(&d);
                            out.push(b'\n');
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// Annotation dictionaries on this page.
    pub fn annotations(&self) -> Vec<Arc<Dict>> {
        let a = self.doc.dict_get(&self.node.dict, b"Annots");
        let mut out = Vec::new();
        if let Some(arr) = a.as_array() {
            for item in arr {
                if let Object::Dict(d) = self.doc.resolve(item) {
                    out.push(d);
                }
            }
        }
        out
    }
}
