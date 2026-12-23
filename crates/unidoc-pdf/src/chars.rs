//! Character extraction from a PDFium text page.
//!
//! PDFium reports character rectangles in PDF user space (origin bottom-left).
//! `unidoc-model` uses top-left origin PDF points, so every box is flipped
//! vertically using the page height before it leaves this module.

use pdfium_render::prelude::{PdfFontWeight, PdfPage, PdfPageTextChar};
use unidoc_model::{BBox, TextRun};

use crate::PdfError;

/// A single Unicode character from the page's text layer.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfChar {
    /// The character itself as a UTF-8 string (one Unicode scalar).
    pub text: String,
    /// Bounding box `[x0, top, x1, bottom]` in PDF points, top-left origin.
    pub bbox: BBox,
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

/// Extract all characters of `page` in PDFium content-stream order.
pub(crate) fn extract_chars(
    page: &PdfPage<'_>,
    page_height: f64,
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
        let Ok(rect) = ch.tight_bounds() else {
            // Some entries (for example generated hyphens) have no glyph box
            // that can be used for layout geometry.
            continue;
        };

        let left = rect.left().value as f64;
        let right = rect.right().value as f64;
        let top = page_height - rect.top().value as f64;
        let bottom = page_height - rect.bottom().value as f64;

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
        let rotated = matrix
            .map(|matrix| matrix.b().abs() > 0.05 || matrix.c().abs() > 0.05)
            .unwrap_or(false);

        result.push(PdfChar {
            text: unicode.to_string(),
            bbox: [left, top, right, bottom],
            font_name,
            font_size,
            bold,
            italic,
            underline: false,
            color: fill_color(&ch),
            rotated,
        });
    }

    Ok(result)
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

    #[test]
    fn pdf_char_converts_to_text_run() {
        let ch = PdfChar {
            text: "A".to_string(),
            bbox: [10.0, 20.0, 30.0, 40.0],
            font_name: "Helvetica-Bold".to_string(),
            font_size: 12.0,
            bold: true,
            italic: false,
            underline: false,
            color: "#112233".to_string(),
            rotated: false,
        };
        let run: TextRun = ch.into();
        assert_eq!(run.text, "A");
        assert_eq!(run.font_name, "Helvetica-Bold");
        assert_eq!(run.font_size, 12.0);
        assert!(run.bold);
        assert!(!run.italic);
        assert!(!run.underline);
        assert_eq!(run.color, "#112233");
    }
}
