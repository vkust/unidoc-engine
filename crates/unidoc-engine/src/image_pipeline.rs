//! Standalone image pipeline: each decoded frame becomes one A4 page.
//!
//! With OCR enabled, frames are recognized and laid out into editable
//! blocks; if no text is found (or OCR is disabled) the page is a single
//! picture block fitted into the A4 content box. OCR models are loaded
//! lazily, so `ocr_enabled = false` never touches them. PNG/JPEG originals
//! without rotation are embedded as-is; other frames are re-encoded as PNG.

use std::path::Path;

use unidoc_layout::columns::reading_order;
use unidoc_layout::ocr_layout::{OcrLayoutContext, RectMap};
use unidoc_model::{BBox, Block, BlockKind, Document, ImageAsset, Page};
use unidoc_ocr::{decode_image_file, resolve_models_dir, DecodedFrame, OcrEngine};

use crate::image_fit::a4_layout;
use crate::ocr_support::{has_text_content, ocr_layout_blocks, rgb_image_asset};
use crate::{EngineError, ParseOptions};

/// Parse a standalone image file (PNG, JPEG, WebP, BMP, TIFF, GIF) into a
/// [`Document`] with one A4 page per frame (`scanned = true`).
///
/// Each frame is fitted onto an A4 page (landscape for wide images,
/// portrait otherwise) with an 18 pt margin. When OCR is enabled the frame
/// is recognized; if any text or table is found the page carries only those
/// editable blocks in reading order, otherwise it falls back to a single
/// image block covering the fitted content box. When OCR is disabled the
/// image block is used without loading models.
pub fn parse_image(path: &Path, opts: &ParseOptions) -> Result<Document, EngineError> {
    let frames = decode_image_file(path).map_err(EngineError::from_ocr)?;
    let mut ocr_engine: Option<OcrEngine> = None;
    let mut pages = Vec::with_capacity(frames.len());
    for (index, frame) in frames.into_iter().enumerate() {
        let (width, height, content) = a4_layout(frame.rgb.width(), frame.rgb.height());
        let blocks = if opts.ocr_enabled {
            let engine = load_engine(&mut ocr_engine, opts)?;
            let recognized = engine.lines(&frame.rgb).map_err(EngineError::from_ocr)?;
            let ctx = layout_context(&frame.rgb, width, height, content);
            let blocks = ocr_layout_blocks(&frame.rgb, recognized, &ctx);
            if has_text_content(&blocks) {
                reading_order(blocks, width)
            } else {
                vec![picture_block(&frame, content)?]
            }
        } else {
            vec![picture_block(&frame, content)?]
        };
        pages.push(Page {
            number: index + 1,
            width,
            height,
            blocks,
            furniture: Vec::new(),
            background: None,
        });
    }
    let mut document = Document::new("unidoc", &path.to_string_lossy());
    document.scanned = true;
    document.pages = pages;
    Ok(document)
}

/// Lazily resolve and load the OCR engine once per document.
fn load_engine<'a>(
    slot: &'a mut Option<OcrEngine>,
    opts: &ParseOptions,
) -> Result<&'a OcrEngine, EngineError> {
    if slot.is_none() {
        let models_dir =
            resolve_models_dir(opts.models_dir.as_deref()).map_err(EngineError::from_ocr)?;
        *slot = Some(OcrEngine::load(&models_dir).map_err(EngineError::from_ocr)?);
    }
    Ok(slot.as_ref().expect("OCR engine is loaded above"))
}

/// Map OCR pixel boxes onto the fitted A4 content box.
fn layout_context<'a>(
    image: &'a image::RgbImage,
    page_width: f64,
    page_height: f64,
    content: BBox,
) -> OcrLayoutContext<'a> {
    let map = RectMap {
        sx: (content[2] - content[0]) / f64::from(image.width()),
        sy: (content[3] - content[1]) / f64::from(image.height()),
        ox: content[0],
        oy: content[1],
    };
    OcrLayoutContext {
        image,
        page_width,
        page_height,
        map,
    }
}

/// One picture block over `content`, carrying the original PNG/JPEG bytes
/// when they can be embedded unchanged and a PNG re-encoding otherwise.
fn picture_block(frame: &DecodedFrame, content: BBox) -> Result<Block, EngineError> {
    let (width, height) = frame.rgb.dimensions();
    let asset = match &frame.original {
        Some(original) => ImageAsset {
            data: original.bytes.clone(),
            ext: original.ext.clone(),
            width,
            height,
        },
        None => rgb_image_asset(&frame.rgb)?,
    };
    let mut block = Block::new(BlockKind::Image, content);
    block.image = Some(asset);
    Ok(block)
}
