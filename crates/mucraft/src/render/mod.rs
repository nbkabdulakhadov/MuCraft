//! Page rendering: content interpretation onto devices.

pub mod cache;
pub mod colorspace;
pub mod device;
pub mod draw;
pub mod font;
pub mod fontsub;
pub mod function;
pub mod icc;
pub mod image;
pub mod interp;
pub mod shading;

use crate::error::Result;
use crate::geom::{IRect, Matrix, Rect};
use crate::pdf::object::Object;
use crate::pdf::page::Page;
use crate::raster::pixmap::Pixmap;
use device::Device;
use interp::{Interp, OcConfig};
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    /// Scale factor (dpi / 72).
    pub zoom: f32,
    /// Extra rotation in degrees (multiple of 90).
    pub rotate: i32,
    /// Transparent background (RGBA) instead of white RGB.
    pub alpha: bool,
    /// Render annotation appearances.
    pub annotations: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions { zoom: 1.0, rotate: 0, alpha: false, annotations: true }
    }
}

/// Page-space to device-space transform and the device pixel bounds.
pub fn page_transform(page: &Page, zoom: f32, rotate: i32) -> (Matrix, IRect) {
    let base = page.base_transform();
    let mut m = base.concat(&Matrix::scale(zoom, zoom));
    if rotate % 360 != 0 {
        m = m.concat(&Matrix::rotate(rotate as f32));
    }
    let b = m.transform_rect(&page.crop_box());
    let m = m.concat(&Matrix::translate(-b.x0, -b.y0));
    let b = m.transform_rect(&page.crop_box());
    let ir = IRect::new(0, 0, (b.width() - 0.01).ceil().max(1.0) as i32, (b.height() - 0.01).ceil().max(1.0) as i32);
    (m, ir)
}

fn oc_config(page: &Page) -> Arc<OcConfig> {
    Arc::new(OcConfig::load(&page.doc))
}

/// Runs the page contents (and optionally annotations) on a device.
pub fn run_page(page: &Page, dev: &mut dyn Device, ctm: Matrix, annotations: bool) {
    let doc = &page.doc;
    let oc = oc_config(page);
    let res = page.resources();
    let content = page.contents();
    {
        let mut it = Interp::new(doc, dev, ctm, oc.clone());
        // Clip to the crop box.
        it.run(&content, res.as_ref());
    }
    if annotations {
        run_annotations(page, dev, ctm, oc);
    }
}

fn run_annotations(page: &Page, dev: &mut dyn Device, ctm: Matrix, oc: Arc<OcConfig>) {
    let doc = &page.doc;
    for a in page.annotations() {
        let flags = doc.dict_get_int(&a, b"F").unwrap_or(0);
        if flags & (2 | 32) != 0 {
            continue;
        }
        if doc.dict_get(&a, b"Subtype").is_name(b"Popup") {
            continue;
        }
        if let Some(oco) = a.get(b"OC") {
            if !oc.visible(doc, oco) {
                continue;
            }
        }
        let ap = doc.dict_get(&a, b"AP");
        let Some(apd) = ap.as_dict() else { continue };
        let n = apd.get(b"N").cloned().unwrap_or(Object::Null);
        let mut nref = n.as_ref();
        let mut nobj = doc.resolve(&n);
        if nobj.as_stream().is_none() {
            // Appearance states.
            let Some(states) = nobj.as_dict() else { continue };
            let Some(st) = doc.dict_get(&a, b"AS").as_name().map(|s| s.to_vec()) else { continue };
            let Some(o) = states.get(&st).cloned() else { continue };
            nref = o.as_ref();
            nobj = doc.resolve(&o);
        }
        let Some(s) = nobj.as_stream().cloned() else { continue };
        let Some(rect) = a.get(b"Rect").and_then(|r| doc.rect(r)) else { continue };
        let bbox = s.dict.get(b"BBox").and_then(|b| doc.rect(b)).unwrap_or(rect);
        let fm = doc.dict_get(&s.dict, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
        let t = fm.transform_rect(&bbox);
        if t.width() <= 0.0 || t.height() <= 0.0 {
            continue;
        }
        let sx = rect.width() / t.width();
        let sy = rect.height() / t.height();
        let am = Matrix::new(sx, 0.0, 0.0, sy, rect.x0 - t.x0 * sx, rect.y0 - t.y0 * sy);
        let mut it = Interp::new(doc, dev, am.concat(&ctm), oc.clone());
        it.run_form(&s, nref, page.resources().as_ref());
    }
}

/// Renders a page to a pixmap.
pub fn render_page(page: &Page, opts: &RenderOptions) -> Result<Pixmap> {
    let (ctm, ir) = page_transform(page, opts.zoom, opts.rotate);
    let pix = if opts.alpha { Pixmap::new(ir, 4, true) } else { Pixmap::filled(ir, 3, false, 255) };
    let caches = &page.doc.inner.resources;
    let mut dev = draw::DrawDevice::new(pix, Some(caches));
    run_page(page, &mut dev, ctm, opts.annotations);
    Ok(dev.finish())
}

/// Bounds helper for callers.
pub fn page_device_bounds(page: &Page, zoom: f32) -> Rect {
    page_transform(page, zoom, 0).1.to_rect()
}
