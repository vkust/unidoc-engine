//! UniDoc layout engine.
//!
//! Turns PDFium characters and graphics into logical page blocks: the
//! line/run builder and the block/furniture heuristics ported from PdfToAll's
//! `ingest.py`.

#![forbid(unsafe_code)]

use unidoc_model::BBox;

pub mod blocks;
pub mod columns;
pub mod lines;
pub mod ocr_layout;
pub mod ocr_tables;
pub mod tables;

/// True when `(x, y)` lies inside `bbox` grown by `pad` on every side.
///
/// Coordinates use top-left-origin PDF points:
/// `bbox = [x0, top, x1, bottom]`.
pub fn point_in_bbox(bbox: &BBox, x: f64, y: f64, pad: f64) -> bool {
    let [x0, top, x1, bottom] = *bbox;
    x >= x0 - pad && x <= x1 + pad && y >= top - pad && y <= bottom + pad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_in_bbox_respects_padding() {
        let bbox = [10.0, 20.0, 30.0, 40.0];
        assert!(point_in_bbox(&bbox, 10.0, 20.0, 0.0));
        assert!(point_in_bbox(&bbox, 20.0, 30.0, 0.0));
        assert!(!point_in_bbox(&bbox, 9.0, 20.0, 0.0));
        assert!(point_in_bbox(&bbox, 9.0, 20.0, 1.0));
        assert!(!point_in_bbox(&bbox, 8.9, 20.0, 1.0));
        assert!(!point_in_bbox(&bbox, 20.0, 41.1, 1.0));
    }
}
