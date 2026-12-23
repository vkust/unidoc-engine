//! UniDoc OCR: image decoding and PP-OCR ONNX inference.
//!
//! Image decoding turns PNG, JPEG, WebP, BMP, TIFF (including multi-page)
//! and GIF (all frames) into RGB8 frames suitable for the OCR pipeline:
//! EXIF orientation is applied, transparency is flattened onto white, and
//! the original file bytes are kept only when they can be embedded as-is
//! (single-frame opaque PNG/JPEG without rotation).

mod image_input;

pub use image_input::{decode_image_file, DecodedFrame, OriginalBytes};

/// Errors returned by the OCR crate.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OcrError {
    /// The input is not a readable image (bad bytes, unsupported codec, ...).
    #[error("cannot read image: {0}")]
    Image(String),
    /// Model files are not installed in the models directory.
    #[error(
        "OCR model files are missing ({0}); run scripts/fetch_models.py or set UNIDOC_MODELS_DIR"
    )]
    MissingModel(String),
    /// A model file failed validation (checksum, operator, metadata, ...).
    #[error("OCR model error: {0}")]
    Model(String),
    /// Inference failed while running the OCR models.
    #[error("OCR inference failed: {0}")]
    Inference(String),
}
