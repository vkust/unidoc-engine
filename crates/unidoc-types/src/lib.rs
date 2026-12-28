//! Shared extraction types passed from PDFium/OCR ingestion into layout
//! analysis and the document pipeline.
//!
//! These types are pure data: they use `unidoc-model` coordinates (PDF points,
//! top-left origin) and carry no dependency on PDFium or any native engine, so
//! layout crates can consume them without linking the PDF layer.

#![forbid(unsafe_code)]

use unidoc_model::{BBox, TextRun};

/// A single Unicode character from the page's text layer.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfChar {
    /// The character itself as a UTF-8 string (one Unicode scalar).
    pub text: String,
    /// Bounding box `[x0, top, x1, bottom]` in PDF points, top-left origin.
    pub bbox: BBox,
    /// Baseline position (top-left origin y); `0.0` when unavailable.
    pub baseline: f64,
    /// Font name as reported by PDFium (e.g. `Helvetica-Bold`).
    pub font_name: String,
    /// Font size in PDF points.
    pub font_size: f64,
    /// True when the font is bold.
    pub bold: bool,
    /// True when the font is italic/oblique.
    pub italic: bool,
    /// Underline state. PDFium's text API does not expose underlines, so this
    /// is always `false` for now; underlines are separate vector paths.
    pub underline: bool,
    /// Fill colour as `#RRGGBB` (uppercase hex); black when unavailable.
    pub color: String,
    /// True when the character's text matrix is rotated away from horizontal
    /// (for example a vertical margin stamp or a rotated table header). Such
    /// glyphs are kept for table cell extraction but must not join horizontal
    /// text lines.
    pub rotated: bool,
    /// Baseline direction snapped to the nearest quarter turn clockwise in
    /// canonical page space: `0.0`, `90.0`, `180.0` or `270.0`. A 90-degree
    /// value is bottom-to-top vertical text, 270 is top-to-bottom.
    pub rotation: f64,
}

impl From<PdfChar> for TextRun {
    fn from(ch: PdfChar) -> Self {
        TextRun {
            text: ch.text,
            font_name: ch.font_name,
            font_size: ch.font_size,
            bold: ch.bold,
            italic: ch.italic,
            underline: ch.underline,
            color: ch.color,
        }
    }
}

impl From<&PdfChar> for TextRun {
    fn from(ch: &PdfChar) -> Self {
        ch.clone().into()
    }
}

/// Shape of a single vector primitive extracted from a PDF page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicKind {
    /// A straight line segment.
    Line,
    /// A closed axis-aligned rectangle.
    Rect,
    /// A curved (cubic Bézier) segment.
    Curve,
    /// A closed filled polygon built from a non-rectangular sub-path.
    Polygon,
}

/// A vector primitive in page coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicPrimitive {
    /// Shape of the primitive.
    pub kind: GraphicKind,
    /// Bounding box `[x0, top, x1, bottom]` in PDF points, top-left origin.
    pub bbox: BBox,
    /// Stroke colour as `#RRGGBB`, or empty when the primitive is not stroked.
    pub stroke_color: String,
    /// Fill colour as `#RRGGBB`, or empty when the primitive is not filled.
    pub fill_color: String,
    /// Stroke width in PDF points; `0.0` when the primitive is not stroked.
    pub stroke_width: f64,
    /// Exact segment geometry in PDF points (top-left origin): two points for a
    /// straight line, a flattened polyline for a Bezier curve or filled
    /// polygon, empty for Rect. Background rendering uses this instead of
    /// guessing from `bbox`.
    pub polyline: Vec<[f64; 2]>,
}

/// A raster image embedded in a PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedImage {
    /// Bounding box `[x0, top, x1, bottom]` in PDF points, top-left origin.
    pub bbox: BBox,
    /// PNG-encoded pixels of the image.
    pub png: Vec<u8>,
    /// Width of the PNG image in pixels.
    pub width: u32,
    /// Height of the PNG image in pixels.
    pub height: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_char() -> PdfChar {
        PdfChar {
            text: "A".to_string(),
            bbox: [10.0, 20.0, 30.0, 40.0],
            baseline: 0.0,
            font_name: "Helvetica-Bold".to_string(),
            font_size: 12.0,
            bold: true,
            italic: false,
            underline: false,
            color: "#112233".to_string(),
            rotated: false,
            rotation: 0.0,
        }
    }

    #[test]
    fn pdf_char_converts_to_text_run() {
        let run: TextRun = sample_char().into();
        assert_eq!(run.text, "A");
        assert_eq!(run.font_name, "Helvetica-Bold");
        assert_eq!(run.font_size, 12.0);
        assert!(run.bold);
        assert!(!run.italic);
        assert!(!run.underline);
        assert_eq!(run.color, "#112233");
    }

    #[test]
    fn pdf_char_reference_converts_to_text_run() {
        let ch = sample_char();
        let run: TextRun = (&ch).into();
        assert_eq!(run.text, ch.text);
        assert_eq!(run.font_name, ch.font_name);
    }
}
