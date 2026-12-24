//! UniDoc OCR: image decoding and PP-OCR ONNX inference.
//!
//! Image decoding turns PNG, JPEG, WebP, BMP, TIFF (including multi-page)
//! and GIF (all frames) into RGB8 frames suitable for the OCR pipeline:
//! EXIF orientation is applied, transparency is flattened onto white, and
//! the original file bytes are kept only when they can be embedded as-is
//! (single-frame opaque PNG/JPEG without rotation).
//!
//! The OCR pipeline runs compact PP-OCR ONNX models (DBNet detector, 0°/180°
//! line classifier, Cyrillic and Latin recognizers) whose files are pinned by
//! size and SHA-256 in `models/manifest.json` and fetched with
//! `scripts/fetch_models.py`.

#![forbid(unsafe_code)]

mod classify;
mod detect;
mod image_input;
mod models;
mod ocr;
mod preprocess;
mod recognize;

pub use image_input::{decode_image_file, DecodedFrame, OriginalBytes};
pub use models::{resolve_models_dir, ModelManifest, ModelSpec};
pub use ocr::{OcrEngine, OcrLine, OcrOptions};
pub use preprocess::{preprocess_scan, ImageTransform, PreprocessResult};
pub use recognize::ctc_decode;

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
