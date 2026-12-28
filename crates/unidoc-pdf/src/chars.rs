//! Character extraction from a PDFium text page.
//!
//! PDFium reports character rectangles in PDF user space (origin bottom-left).
//! `unidoc-model` uses top-left origin PDF points, so every box is flipped
//! vertically using the page height before it leaves this module.

use pdfium_render::prelude::{PdfFontWeight, PdfPage, PdfPageTextChar};
use unidoc_types::PdfChar;

use crate::space::PageSpace;
use crate::PdfError;

/// Extract all characters of `page` in PDFium content-stream order.
pub(crate) fn extract_chars(
    page: &PdfPage<'_>,
    space: PageSpace,
) -> Result<Vec<PdfChar>, PdfError> {
    let text_page = page
        .text()
        .map_err(|err| PdfError::Decode(format!("cannot load page text: {err}")))?;
    let chars = text_page.chars();
    let mut result = Vec::with_capacity(chars.len());

    for ch in chars.iter() {
        let Some(unicode) = ch.unicode_char() else {
            continue;
        };
        let rect = ch
            .loose_bounds()
            .or_else(|_| ch.tight_bounds())
            .map_err(|_| {
                // Some entries (for example generated hyphens) have no glyph box
                // that can be used for layout geometry.
                PdfError::Decode("missing glyph box".to_string())
            });
        let Ok(rect) = rect else {
            continue;
        };

        let raw_bbox = space.raw_rect_to_bbox(
            f64::from(rect.left().value),
            f64::from(rect.bottom().value),
            f64::from(rect.right().value),
            f64::from(rect.top().value),
        );
        let bbox = space.to_canonical_bbox(raw_bbox);

        let origin = ch
            .origin()
            .ok()
            .and_then(|(x, y)| {
                let (raw_x, raw_top) = space.raw_point(f64::from(x.value), f64::from(y.value));
                let (_, top) = space.to_canonical_point(raw_x, raw_top);
                top.is_finite().then_some(top)
            })
            .unwrap_or(0.0);
        let font_name = ch.font_name();
        let matrix = ch.matrix().ok();
        // `unscaled_font_size` is in text space; PDFs that scale the text
        // matrix (for example this book's 1pt font scaled by 10) report 1.0
        // there, so multiply by the matrix scale to get the rendered size.
        let scale = matrix
            .map(|matrix| f64::from(matrix.a()).hypot(f64::from(matrix.b())))
            .filter(|scale| scale.is_finite() && *scale > 0.0)
            .unwrap_or(1.0);
        let font_size = ch.unscaled_font_size().value as f64 * scale;
        let bold = is_bold(&ch, &font_name);
        let italic = is_italic(&ch, &font_name);
        let (rotated, rotation) = matrix
            .as_ref()
            .map(|matrix| {
                let (a, b) =
                    space.vector_to_canonical(f64::from(matrix.a()), f64::from(matrix.b()));
                (is_rotated_components(a, b), snap_rotation(b.atan2(a)))
            })
            .unwrap_or((false, 0.0));

        result.push(PdfChar {
            text: unicode.to_string(),
            bbox,
            baseline: origin,
            font_name,
            font_size,
            bold,
            italic,
            underline: false,
            color: fill_color(&ch),
            rotated,
            rotation,
        });
    }

    Ok(result)
}

/// True when the text baseline is rotated away from horizontal (vertical
/// headers/stamps). A non-zero shear `c` with horizontal `(a, b)` is synthetic
/// italic slant (for example SymbolMT Greek glyphs), not a rotated glyph.
#[cfg(test)]
fn is_rotated_matrix(matrix: &pdfium_render::prelude::PdfMatrix) -> bool {
    is_rotated_components(f64::from(matrix.a()), f64::from(matrix.b()))
}

fn snap_rotation(angle_rad: f64) -> f64 {
    if !angle_rad.is_finite() {
        return 0.0;
    }
    let degrees = angle_rad.to_degrees().rem_euclid(360.0);
    let mut snapped = (degrees / 90.0).round() * 90.0;
    if snapped >= 360.0 {
        snapped = 0.0;
    }
    snapped
}

fn is_rotated_components(a: f64, b: f64) -> bool {
    let scale = a.hypot(b);
    scale > 1e-6 && b.abs() > 0.25 * scale
}

fn fill_color(ch: &PdfPageTextChar<'_>) -> String {
    match ch.fill_color() {
        Ok(color) => format!(
            "#{:02X}{:02X}{:02X}",
            color.red(),
            color.green(),
            color.blue()
        ),
        Err(_) => "#000000".to_string(),
    }
}

fn is_bold(ch: &PdfPageTextChar<'_>, font_name: &str) -> bool {
    if ch.font_is_bold_reenforced() {
        return true;
    }

    if let Some(weight) = ch.font_weight() {
        let heavy = match weight {
            PdfFontWeight::Weight600
            | PdfFontWeight::Weight700Bold
            | PdfFontWeight::Weight800
            | PdfFontWeight::Weight900 => true,
            PdfFontWeight::Custom(value) => value >= 600,
            _ => false,
        };
        if heavy {
            return true;
        }
    }

    font_name_is_bold(font_name)
}

fn is_italic(ch: &PdfPageTextChar<'_>, font_name: &str) -> bool {
    ch.font_is_italic() || font_name_is_italic(font_name)
}

fn font_name_is_bold(font_name: &str) -> bool {
    let name = font_name.to_ascii_lowercase();
    const BOLD_MARKERS: [&str; 7] = [
        "bold",
        "black",
        "heavy",
        "semibold",
        "semi-bold",
        "demi",
        "-bd",
    ];
    BOLD_MARKERS.iter().any(|marker| name.contains(marker)) || name.contains("bdit")
}

fn font_name_is_italic(font_name: &str) -> bool {
    let name = font_name.to_ascii_lowercase();
    const ITALIC_MARKERS: [&str; 5] = ["italic", "oblique", "ital", "-it", "bdit"];
    ITALIC_MARKERS.iter().any(|marker| name.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_matrix_distinguishes_vertical_text_from_italic_shear() {
        use pdfium_render::prelude::PdfMatrix;
        assert!(!is_rotated_matrix(&PdfMatrix::new(
            12.0, 0.0, 0.0, 12.0, 0.0, 0.0
        )));
        // SymbolMT synthetic italic shear (c != 0, baseline still horizontal).
        assert!(!is_rotated_matrix(&PdfMatrix::new(
            12.0, 0.0, 4.0, 12.0, 0.0, 0.0
        )));
        // 90° vertical header text.
        assert!(is_rotated_matrix(&PdfMatrix::new(
            0.0, 12.0, -12.0, 0.0, 0.0, 0.0
        )));
        // 270° vertical text.
        assert!(is_rotated_matrix(&PdfMatrix::new(
            0.0, -12.0, 12.0, 0.0, 0.0, 0.0
        )));
    }

    #[test]
    fn bold_font_name_heuristics() {
        for name in [
            "Helvetica-Bold",
            "ABCDEE+TimesNewRomanPS-BoldMT",
            "Arial-Black",
            "Inter-SemiBold",
            "Roboto-DemiBold",
            "Font-Bd",
            "Arial-BoldItalicMT",
            "Arial-BoldMT",
        ] {
            assert!(font_name_is_bold(name), "{name} should be bold");
        }
        for name in [
            "Helvetica",
            "ZapfDingbats",
            "Times-Roman",
            "ArialMT",
            "Segoe UI",
            "",
        ] {
            assert!(!font_name_is_bold(name), "{name} should not be bold");
        }
    }

    #[test]
    fn italic_font_name_heuristics() {
        for name in [
            "Helvetica-Oblique",
            "ABCDEE+TimesNewRomanPS-ItalicMT",
            "Arial-BoldItalicMT",
            "NimbusRomNo9L-ReguItal",
            "SegoeUI-It",
            "Font-BdIt",
        ] {
            assert!(font_name_is_italic(name), "{name} should be italic");
        }
        for name in ["Helvetica", "ArialMT", "ZapfDingbats", "Times-Roman", ""] {
            assert!(!font_name_is_italic(name), "{name} should not be italic");
        }
    }
}
