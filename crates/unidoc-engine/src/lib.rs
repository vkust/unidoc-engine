//! UniDoc document pipeline.
//!
//! Turns PDF files into [`unidoc_model::Document`] values: born-digital pages
//! go through PDFium text/graphics/images extraction, layout classification
//! and reading-order sorting; scanned pages (fewer than [`OCR_MIN_CHARS`]
//! non-whitespace characters) are rendered and either OCR'd with the compact
//! PP-OCR models or replaced by a single page image when OCR is disabled.
//! OCR models are loaded lazily, so digital documents never touch them.

#![forbid(unsafe_code)]

mod background;
mod image_fit;
mod pdf_pipeline;

use std::path::{Path, PathBuf};

use unidoc_model::Document;
use unidoc_ocr::OcrError;

pub use image_fit::a4_layout;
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
        let message = err.to_string();
        let message =
            if message.contains("fetch_models.py") || message.contains("UNIDOC_MODELS_DIR") {
                message
            } else {
                format!("{message}; run scripts/fetch_models.py or set UNIDOC_MODELS_DIR")
            };
        match err {
            OcrError::Image(_) => EngineError::Input(message),
            OcrError::MissingModel(_) | OcrError::Model(_) | OcrError::Inference(_) => {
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
        return parse_image_pending(path);
    }
    let bytes = std::fs::read(path).map_err(|err| {
        EngineError::Input(format!("cannot read input file {}: {err}", path.display()))
    })?;
    if sniff_is_pdf(&bytes) {
        return parse_pdf(path, opts);
    }
    if sniff_is_image(&bytes) {
        return parse_image_pending(path);
    }
    Err(EngineError::Input(format!(
        "unsupported input file {}: expected a PDF or an image",
        path.display()
    )))
}

/// Placeholder for standalone image input; the image pipeline is added by the
/// next task. Keeping the dispatch here lets Task 13 plug in `parse_image`
/// without touching the PDF path.
fn parse_image_pending(path: &Path) -> Result<Document, EngineError> {
    Err(EngineError::Input(format!(
        "image input is not implemented yet: {}",
        path.display()
    )))
}
