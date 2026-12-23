//! A4 page layout for standalone images (used by the image pipeline).

use unidoc_model::BBox;

/// A4 width in PDF points.
const A4_WIDTH: f64 = 595.28;
/// A4 height in PDF points.
const A4_HEIGHT: f64 = 841.89;
/// Page margin around fitted image content in PDF points.
const MARGIN: f64 = 18.0;

/// Fit an image of `image_w` x `image_h` pixels onto an A4 page.
///
/// Landscape orientation (841.89 x 595.28 pt) is chosen when the image is
/// wider than tall, portrait (595.28 x 841.89 pt) otherwise. The image is
/// scaled uniformly to fit inside the 18 pt margin and centered horizontally
/// and vertically. Returns `(page_width, page_height, content_bbox)` in PDF
/// points with top-left origin.
pub fn a4_layout(image_w: u32, image_h: u32) -> (f64, f64, BBox) {
    let (page_w, page_h) = if image_w > image_h {
        (A4_HEIGHT, A4_WIDTH)
    } else {
        (A4_WIDTH, A4_HEIGHT)
    };
    if image_w == 0 || image_h == 0 {
        let cx = page_w / 2.0;
        let cy = page_h / 2.0;
        return (page_w, page_h, [cx, cy, cx, cy]);
    }
    let available_w = page_w - 2.0 * MARGIN;
    let available_h = page_h - 2.0 * MARGIN;
    let width = f64::from(image_w);
    let height = f64::from(image_h);
    let scale = (available_w / width).min(available_h / height);
    let content_w = width * scale;
    let content_h = height * scale;
    let x0 = (page_w - content_w) / 2.0;
    let y0 = (page_h - content_h) / 2.0;
    (page_w, page_h, [x0, y0, x0 + content_w, y0 + content_h])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landscape_image_uses_landscape_a4_with_full_available_width() {
        let (pw, ph, bbox) = a4_layout(800, 500);
        assert!((pw - 841.89).abs() < 1e-9);
        assert!((ph - 595.28).abs() < 1e-9);
        assert!((bbox[0] - 18.0).abs() < 1e-9);
        assert!((bbox[2] - 823.89).abs() < 1e-9);
        let content_h = bbox[3] - bbox[1];
        assert!((content_h - 500.0 * 805.89 / 800.0).abs() < 1e-9);
        assert!(((bbox[1] + bbox[3]) / 2.0 - ph / 2.0).abs() < 1e-9);
    }

    #[test]
    fn portrait_image_uses_portrait_a4_with_full_available_height() {
        let (pw, ph, bbox) = a4_layout(500, 800);
        assert!((pw - 595.28).abs() < 1e-9);
        assert!((ph - 841.89).abs() < 1e-9);
        assert!((bbox[1] - 18.0).abs() < 1e-9);
        assert!((bbox[3] - 823.89).abs() < 1e-9);
        let content_w = bbox[2] - bbox[0];
        assert!((content_w - 500.0 * 805.89 / 800.0).abs() < 1e-9);
        assert!(((bbox[0] + bbox[2]) / 2.0 - pw / 2.0).abs() < 1e-9);
    }

    #[test]
    fn square_image_is_portrait_and_centered() {
        let (pw, ph, bbox) = a4_layout(100, 100);
        assert!((pw - 595.28).abs() < 1e-9 && (ph - 841.89).abs() < 1e-9);
        assert!((bbox[0] - bbox[1]).abs() > 1.0);
        assert!(((bbox[0] + bbox[2]) / 2.0 - pw / 2.0).abs() < 1e-9);
        assert!(((bbox[1] + bbox[3]) / 2.0 - ph / 2.0).abs() < 1e-9);
    }

    #[test]
    fn zero_sized_image_does_not_produce_nan() {
        let (pw, ph, bbox) = a4_layout(0, 0);
        assert!(pw.is_finite() && ph.is_finite());
        assert!(bbox.iter().all(|value| value.is_finite()));
    }
}
