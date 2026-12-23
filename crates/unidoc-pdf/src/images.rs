//! Raster image extraction from a PDFium page.
//!
//! Embedded image objects are decoded through PDFium into their intrinsic
//! pixels and re-encoded as PNG. If PDFium cannot decode an image's raw
//! bitmap, the object's bounding box is rendered from the page at 150 dpi
//! instead, so the returned PNG always reflects what is visible on the page.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat};
use pdfium_render::prelude::{
    PdfPage, PdfPageImageObject, PdfPageObject, PdfPageObjectCommon, PdfPageObjectsCommon,
};
use unidoc_model::BBox;

use crate::{PdfDoc, PdfError};

/// Dots per inch used when an image object has to be rendered from the page
/// instead of decoded from its embedded bitmap.
const FALLBACK_IMAGE_DPI: f32 = 150.0;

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

/// Bounding boxes of embedded raster image objects (no pixel decoding).
pub(crate) fn image_boxes(page: &PdfPage<'_>) -> Vec<BBox> {
    let page_height = page.height().value as f64;
    let mut boxes = Vec::new();
    for object in page.objects().iter() {
        if object.as_image_object().is_none() {
            continue;
        }
        let Some(bbox) = object_bbox(&object, page_height) else {
            continue;
        };
        if bbox[2] > bbox[0] && bbox[3] > bbox[1] {
            boxes.push(bbox);
        }
    }
    boxes
}

pub(crate) fn extract_images(
    doc: &PdfDoc,
    page_index: usize,
    page: &PdfPage<'_>,
) -> Result<Vec<ExtractedImage>, PdfError> {
    let page_height = page.height().value as f64;
    let mut images = Vec::new();

    for object in page.objects().iter() {
        let Some(image_object) = object.as_image_object() else {
            continue;
        };
        let Some(bbox) = object_bbox(&object, page_height) else {
            continue;
        };
        if bbox[2] - bbox[0] <= 0.0 || bbox[3] - bbox[1] <= 0.0 {
            continue;
        }

        if let Some(extracted) = decode_raw_image(image_object, bbox)? {
            images.push(extracted);
            continue;
        }

        // Raw bitmap extraction is not available for this image (for example
        // an image mask or an unusual colour space); fall back to rendering
        // the visible region from the page.
        match doc.render_region(page_index, bbox, FALLBACK_IMAGE_DPI) {
            Ok(rendered) => {
                let width = rendered.width();
                let height = rendered.height();
                let png = encode_png(&DynamicImage::ImageRgb8(rendered))?;
                images.push(ExtractedImage {
                    bbox,
                    png,
                    width,
                    height,
                });
            }
            Err(_) => {
                // Skip degenerate image objects that cannot be rendered at all.
            }
        }
    }

    Ok(images)
}

fn decode_raw_image(
    image: &PdfPageImageObject<'_>,
    bbox: BBox,
) -> Result<Option<ExtractedImage>, PdfError> {
    let Ok(decoded) = image.get_raw_image() else {
        return Ok(None);
    };
    let width = decoded.width();
    let height = decoded.height();
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let png = encode_png(&decoded)?;
    Ok(Some(ExtractedImage {
        bbox,
        png,
        width,
        height,
    }))
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, PdfError> {
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|err| PdfError::Decode(format!("cannot encode image as PNG: {err}")))?;
    Ok(png)
}

fn object_bbox(object: &PdfPageObject<'_>, page_height: f64) -> Option<BBox> {
    let bounds = object.bounds().ok()?;
    let left = f64::from(bounds.left().value);
    let right = f64::from(bounds.right().value);
    let top = page_height - f64::from(bounds.top().value);
    let bottom = page_height - f64::from(bounds.bottom().value);
    let bbox = [left, top, right, bottom];
    bbox.iter().all(|value| value.is_finite()).then_some(bbox)
}
