//! UniDoc document pipeline.
//!
//! Turns PDF files and standalone images into [`unidoc_model::Document`]
//! values: born-digital PDF pages go through PDFium text/graphics/images
//! extraction, layout classification and reading-order sorting; scanned PDF
//! pages (fewer than [`OCR_MIN_CHARS`] non-whitespace characters) and
//! standalone images are either OCR'd with the compact PP-OCR models or
//! replaced by a single image block when OCR is disabled. OCR models are
//! loaded lazily, so digital documents never touch them.

#![forbid(unsafe_code)]

mod background;
mod image_fit;
mod image_pipeline;
mod ocr_support;
mod pdf_pipeline;

use std::path::{Path, PathBuf};

use unidoc_model::Document;
use unidoc_ocr::OcrError;

pub use image_fit::a4_layout;
pub use image_pipeline::parse_image;
pub use pdf_pipeline::parse_pdf;

/// Minimum number of non-whitespace characters for a page to take the digital
/// path; pages with fewer characters are routed to OCR.
pub const OCR_MIN_CHARS: usize = 40;

/// Errors returned by the parsing pipeline and the CLI boundary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// Invalid user input: unreadable/corrupt/encrypted PDF, bad image,
    /// unsupported file type.
    #[error("{0}")]
    Input(String),
    /// OCR engine, model files or inference failure.
    #[error("{0}")]
    Ocr(String),
    /// JSON serialization failure.
    #[error("{0}")]
    Json(String),
    /// Local I/O failure (for example writing the output file).
    #[error("{0}")]
    Io(String),
}

impl EngineError {
    /// Map an OCR error into the engine error type, preserving the
    /// `fetch_models.py` / `UNIDOC_MODELS_DIR` recovery hint.
    pub(crate) fn from_ocr(err: OcrError) -> Self {
        match err {
            // Image decode failures are plain input errors; model hints
            // would only mislead the user.
            OcrError::Image(detail) => EngineError::Input(format!("cannot read image: {detail}")),
            other => {
                let message = other.to_string();
                let message = if message.contains("fetch_models.py")
                    || message.contains("UNIDOC_MODELS_DIR")
                {
                    message
                } else {
                    format!("{message}; run scripts/fetch_models.py or set UNIDOC_MODELS_DIR")
                };
                EngineError::Ocr(message)
            }
        }
    }
}

/// Options controlling PDF/image parsing.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseOptions {
    /// Directory containing `manifest.json` and the OCR model files; when
    /// `None`, `UNIDOC_MODELS_DIR` and standard locations are searched.
    pub models_dir: Option<PathBuf>,
    /// Render resolution for scanned pages in DPI (clamped so the long side
    /// stays at most 3500 pixels).
    pub ocr_dpi: f32,
    /// When `false`, scanned pages become a single full-page image block
    /// without loading OCR models.
    pub ocr_enabled: bool,
    /// Run OCR on every page, including born-digital ones.
    pub force_ocr: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            models_dir: None,
            ocr_dpi: 200.0,
            ocr_enabled: true,
            force_ocr: false,
        }
    }
}

/// Image file extensions recognized by [`parse_file`].
const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif"];

fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
}

fn is_pdf_extension(path: &Path) -> bool {
    extension_lower(path).is_some_and(|ext| ext == "pdf")
}

fn is_image_extension(path: &Path) -> bool {
    extension_lower(path).is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.as_str()))
}

fn sniff_is_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF")
}

fn sniff_is_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"BM")
        || bytes.starts_with(b"II*\0")
        || bytes.starts_with(b"MM\0*")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// Parse a PDF or image file into the document model.
///
/// `.pdf` (case-insensitive) goes to [`parse_pdf`]; known image extensions and
/// files sniffed as PDF or image bytes are dispatched accordingly. Anything
/// else yields [`EngineError::Input`].
pub fn parse_file(path: &Path, opts: &ParseOptions) -> Result<Document, EngineError> {
    if is_pdf_extension(path) {
        return parse_pdf(path, opts);
    }
    if is_image_extension(path) {
        return parse_image(path, opts);
    }
    let bytes = std::fs::read(path).map_err(|err| {
        EngineError::Input(format!("cannot read input file {}: {err}", path.display()))
    })?;
    if sniff_is_pdf(&bytes) {
        return parse_pdf(path, opts);
    }
    if sniff_is_image(&bytes) {
        return parse_image(path, opts);
    }
    Err(EngineError::Input(format!(
        "unsupported input file {}: expected a PDF or an image",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_ocr_keeps_image_errors_as_plain_input_errors() {
        let err = EngineError::from_ocr(OcrError::Image("corrupt.png: invalid data".to_string()));
        assert!(matches!(err, EngineError::Input(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "cannot read image: corrupt.png: invalid data"
        );
    }

    #[test]
    fn from_ocr_preserves_or_adds_the_models_hint_for_ocr_errors() {
        let missing = EngineError::from_ocr(OcrError::MissingModel(
            "manifest.json not found; run scripts/fetch_models.py".to_string(),
        ));
        assert!(matches!(missing, EngineError::Ocr(_)), "{missing:?}");
        assert_eq!(
            missing.to_string(),
            "OCR model files are missing (manifest.json not found; run scripts/fetch_models.py); run scripts/fetch_models.py or set UNIDOC_MODELS_DIR"
        );

        let inference = EngineError::from_ocr(OcrError::Inference("timeout".to_string()));
        assert!(matches!(inference, EngineError::Ocr(_)), "{inference:?}");
        assert!(inference
            .to_string()
            .ends_with("run scripts/fetch_models.py or set UNIDOC_MODELS_DIR"));
    }
}
