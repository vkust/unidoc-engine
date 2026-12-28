//! Page coordinate space normalization for `/Rotate` pages.
//!
//! PDFium reports characters, path points and image bounds in the page's
//! unrotated user space (`MediaBox`/`CropBox` axes), while `PdfPage::width`,
//! `PdfPage::height` and rasterization already include the intrinsic `/Rotate`
//! flag. Using the display size to flip raw boxes therefore shifts every box
//! by the page height difference and clips content at the display width.
//!
//! A rotated page has two natural coordinate spaces:
//!
//! * the raw page space, where the content stream was authored;
//! * the display space a PDF viewer shows after applying `/Rotate`.
//!
//! For digital text, one of them is the upright reading orientation. We use
//! the dominant text baseline direction to choose it and then put every
//! extracted object into that canonical, upright space. Pages without text
//! default to the viewer display orientation.

use pdfium_render::prelude::PdfPage;

use crate::PdfError;

/// Width/height and coordinate transform of one PDF page.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageSpace {
    /// Left/bottom origin of the visible page box in PDF user space.
    left: f64,
    bottom: f64,
    raw_width: f64,
    raw_height: f64,
    /// Intrinsic clockwise `/Rotate` in degrees (0, 90, 180 or 270).
    page_rotation: u16,
    /// Clockwise rotation from raw space to canonical space. Zero means the
    /// canonical space is the raw (unrotated) page; otherwise it is display.
    canonical_rotation: u16,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl PageSpace {
    pub(crate) fn for_page(page: &PdfPage<'_>) -> Result<Self, PdfError> {
        let (left, bottom, right, top) = visible_rect(page);
        let mut raw_width = (right - left).abs();
        let mut raw_height = (top - bottom).abs();
        let page_rotation = page_rotation(page);
        if !(raw_width > 0.0 && raw_height > 0.0) {
            let display_width = f64::from(page.width().value);
            let display_height = f64::from(page.height().value);
            if swaps_axes(page_rotation) {
                raw_width = display_height;
                raw_height = display_width;
            } else {
                raw_width = display_width;
                raw_height = display_height;
            }
        }

        let canonical_rotation = if page_rotation == 0 {
            0
        } else if display_text_score(page) > raw_text_score(page) {
            page_rotation
        } else {
            0
        };
        let (width, height) = if swaps_axes(canonical_rotation) {
            (raw_height, raw_width)
        } else {
            (raw_width, raw_height)
        };

        Ok(Self {
            left,
            bottom,
            raw_width,
            raw_height,
            page_rotation,
            canonical_rotation,
            width,
            height,
        })
    }

    pub(crate) fn page_rotation(&self) -> u16 {
        self.page_rotation
    }

    pub(crate) fn canonical_rotation(&self) -> u16 {
        self.canonical_rotation
    }

    pub(crate) fn raw_width(&self) -> f64 {
        self.raw_width
    }

    pub(crate) fn raw_height(&self) -> f64 {
        self.raw_height
    }

    /// Convert PDF user-space coordinates (origin bottom-left) to a raw
    /// top-left-origin box.
    pub(crate) fn raw_rect_to_bbox(
        &self,
        left: f64,
        bottom: f64,
        right: f64,
        top: f64,
    ) -> [f64; 4] {
        let x0 = left - self.left;
        let x1 = right - self.left;
        let y0 = self.bottom + self.raw_height - top;
        let y1 = self.bottom + self.raw_height - bottom;
        [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
    }

    /// Convert a PDF user-space point (origin bottom-left) to raw top-left.
    pub(crate) fn raw_point(&self, x: f64, y: f64) -> (f64, f64) {
        (x - self.left, self.bottom + self.raw_height - y)
    }

    /// Convert a raw top-left-origin box to canonical page space.
    pub(crate) fn to_canonical_bbox(self, bbox: [f64; 4]) -> [f64; 4] {
        if self.canonical_rotation == 0 {
            return bbox;
        }
        rotate_bbox(
            bbox,
            self.canonical_rotation,
            self.raw_width,
            self.raw_height,
        )
    }

    /// Convert a raw top-left-origin point to canonical page space.
    pub(crate) fn to_canonical_point(self, x: f64, y: f64) -> (f64, f64) {
        if self.canonical_rotation == 0 {
            return (x, y);
        }
        rotate_point(
            (x, y),
            self.canonical_rotation,
            self.raw_width,
            self.raw_height,
        )
    }

    /// Rotate a PDF baseline direction vector `(a, b)` by the canonical
    /// clockwise rotation so callers can tell vertical text in canonical space.
    pub(crate) fn vector_to_canonical(&self, a: f64, b: f64) -> (f64, f64) {
        match self.canonical_rotation {
            90 => (b, -a),
            180 => (-a, -b),
            270 => (-b, a),
            _ => (a, b),
        }
    }
}

fn swaps_axes(rotation: u16) -> bool {
    rotation == 90 || rotation == 270
}

fn page_rotation(page: &PdfPage<'_>) -> u16 {
    match page.rotation() {
        Ok(rotation) => rotation.as_degrees().rem_euclid(360.0).round() as u16 % 360,
        Err(_) => 0,
    }
}

fn visible_rect(page: &PdfPage<'_>) -> (f64, f64, f64, f64) {
    let boundaries = page.boundaries();
    for bounds in [
        boundaries.crop().ok().map(|value| value.bounds),
        boundaries.media().ok().map(|value| value.bounds),
    ]
    .into_iter()
    .flatten()
    {
        let left = f64::from(bounds.left().value);
        let bottom = f64::from(bounds.bottom().value);
        let right = f64::from(bounds.right().value);
        let top = f64::from(bounds.top().value);
        if right > left && top > bottom {
            return (left, bottom, right, top);
        }
    }
    // Last-resort box matching PDFium's display dimensions (rotation 0).
    let width = f64::from(page.width().value);
    let height = f64::from(page.height().value);
    (0.0, 0.0, width, height)
}

fn raw_text_score(page: &PdfPage<'_>) -> f64 {
    text_orientation_score(page, |a, b| (a, b))
}

fn display_text_score(page: &PdfPage<'_>) -> f64 {
    let rotation = page_rotation(page);
    text_orientation_score(page, move |a, b| match rotation {
        90 => (b, -a),
        180 => (-a, -b),
        270 => (-b, a),
        _ => (a, b),
    })
}

fn text_orientation_score<F>(page: &PdfPage<'_>, transform: F) -> f64
where
    F: Fn(f64, f64) -> (f64, f64),
{
    let Ok(text_page) = page.text() else {
        return 0.0;
    };
    let mut score = 0.0;
    for ch in text_page.chars().iter() {
        let Some(unicode) = ch.unicode_char() else {
            continue;
        };
        if unicode.is_whitespace() {
            continue;
        }
        let Ok(matrix) = ch.matrix() else {
            continue;
        };
        let a = f64::from(matrix.a());
        let b = f64::from(matrix.b());
        let scale = a.hypot(b);
        if !scale.is_finite() || scale <= 1e-6 {
            continue;
        }
        let (a, _) = transform(a, b);
        score += a / scale;
    }
    score
}

/// Rotate a top-left-origin point clockwise by `rotation` degrees inside a
/// raw page of `raw_width` x `raw_height`.
pub(crate) fn rotate_point(
    (x, y): (f64, f64),
    rotation: u16,
    raw_width: f64,
    raw_height: f64,
) -> (f64, f64) {
    match rotation % 360 {
        90 => (raw_height - y, x),
        180 => (raw_width - x, raw_height - y),
        270 => (y, raw_width - x),
        _ => (x, y),
    }
}

/// Rotate a top-left-origin box clockwise by `rotation` degrees.
pub(crate) fn rotate_bbox(
    bbox: [f64; 4],
    rotation: u16,
    raw_width: f64,
    raw_height: f64,
) -> [f64; 4] {
    let [x0, y0, x1, y1] = bbox;
    let (ax, ay) = rotate_point((x0, y0), rotation, raw_width, raw_height);
    let (bx, by) = rotate_point((x1, y1), rotation, raw_width, raw_height);
    [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
}
