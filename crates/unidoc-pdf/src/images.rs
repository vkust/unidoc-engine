//! Raster image extraction from a PDFium page.
//!
//! Embedded image objects are rasterized through PDFium into PNG pixels.
//! PDFium composites `/SMask` soft masks and image matrices over a white
//! backing, so transparent chart backgrounds stay white instead of becoming
//! opaque black. If PDFium cannot rasterize an object, its bounding box is
//! rendered from the page at 150 dpi instead. Tiny decorative fragments and
//! off-page objects are skipped before the expensive decode step.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use pdfium_render::prelude::{
    PdfPage, PdfPageImageObject, PdfPageObject, PdfPageObjectCommon, PdfPageObjectsCommon,
};
use unidoc_model::BBox;
use unidoc_types::ExtractedImage;

use crate::space::PageSpace;
use crate::{PdfDoc, PdfError};

/// Dots per inch used when an image object has to be rendered from the page
/// instead of decoded from its embedded bitmap.
const FALLBACK_IMAGE_DPI: f32 = 150.0;

/// Bounding boxes of embedded raster image objects (no pixel decoding).
pub(crate) fn image_boxes(page: &PdfPage<'_>, space: PageSpace) -> Vec<BBox> {
    let mut boxes = Vec::new();
    for object in page.objects().iter() {
        if object.as_image_object().is_none() {
            continue;
        }
        let Some(bbox) = object_bbox(&object, space) else {
            continue;
        };
        if bbox[2] - bbox[0] >= 8.0
            && bbox[3] - bbox[1] >= 8.0
            && image_inside_page(bbox, space.width, space.height)
        {
            boxes.push(bbox);
        }
    }
    boxes
}

pub(crate) fn extract_images(
    doc: &PdfDoc,
    page_index: usize,
    page: &PdfPage<'_>,
    space: PageSpace,
) -> Result<Vec<ExtractedImage>, PdfError> {
    let mut images = Vec::new();
    for object in page.objects().iter() {
        let Some(image_object) = object.as_image_object() else {
            continue;
        };
        let Some(bbox) = object_bbox(&object, space) else {
            continue;
        };
        if bbox[2] - bbox[0] <= 0.0 || bbox[3] - bbox[1] <= 0.0 {
            continue;
        }
        // Tiny raster fragments (decorative borders painted as 1x4 px images,
        // repeating rules) are below the pipeline's minimum picture size and
        // would only waste decoding/encoding time.
        if bbox[2] - bbox[0] < 8.0 || bbox[3] - bbox[1] < 8.0 {
            continue;
        }
        // Off-page image objects (clip-path spillover, masks or placement
        // matrices extending far outside the CropBox) are invisible on the
        // page; extracting them would inject a huge bogus picture that
        // overlaps unrelated content.
        if !image_inside_page(bbox, space.width, space.height) {
            continue;
        }

        // Raw bitmap decoding ignores an image's soft mask / stencil mask and
        // yields transparent areas as opaque black (charts exported with
        // transparent backgrounds became black rectangles in DOCX). For any
        // transparency-bearing image, composite it through PDFium instead.
        let raw = decode_raw_image(doc, image_object, bbox, space.canonical_rotation())?;
        if let Some(extracted) = raw {
            images.push(extracted);
            continue;
        }

        // Raw bitmap extraction is not available for this image (transparent
        // mask, image mask or an unusual colour space); fall back to rendering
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
    doc: &PdfDoc,
    image: &PdfPageImageObject<'_>,
    bbox: BBox,
    canonical_rotation: u16,
) -> Result<Option<ExtractedImage>, PdfError> {
    // Composite `/SMask` soft masks and image matrices through PDFium; raw
    // stream decoding ignores them and turns transparent chart backgrounds
    // into opaque black rectangles. PDFium's rendered raster can differ by a
    // pixel from the embedded image dimensions, so restore the original
    // metadata size for stable bbox/aspect mapping.
    let Ok(mut decoded) = image.get_processed_image(&doc.document) else {
        return Ok(None);
    };
    if let (Ok(expected_width), Ok(expected_height)) = (image.width(), image.height()) {
        let (Ok(expected_width), Ok(expected_height)) = (
            u32::try_from(expected_width),
            u32::try_from(expected_height),
        ) else {
            return Ok(None);
        };
        if expected_width > 0
            && expected_height > 0
            && (decoded.width() != expected_width || decoded.height() != expected_height)
        {
            decoded = decoded.resize_exact(
                expected_width,
                expected_height,
                image::imageops::FilterType::Triangle,
            );
        }
    }
    let decoded = match canonical_rotation % 360 {
        90 => decoded.rotate90(),
        180 => decoded.rotate180(),
        270 => decoded.rotate270(),
        _ => decoded,
    };
    let width = decoded.width();
    let height = decoded.height();
    if width == 0 || height == 0 {
        return Ok(None);
    }
    // Flatten any remaining alpha over paper white, matching how the page is
    // rendered by viewers and Word.
    let rgba = decoded.to_rgba8();
    let mut rgb = RgbImage::new(width, height);
    for (dst, src) in rgb.pixels_mut().zip(rgba.pixels()) {
        let alpha = u32::from(src[3]);
        if alpha == 255 {
            *dst = Rgb([src[0], src[1], src[2]]);
        } else {
            let inv = 255 - alpha;
            let blend = |channel: u8| -> u8 {
                ((u32::from(channel) * alpha + 255 * inv + 127) / 255) as u8
            };
            *dst = Rgb([blend(src[0]), blend(src[1]), blend(src[2])]);
        }
    }
    let dynamic = DynamicImage::ImageRgb8(rgb);
    let png = encode_png(&dynamic)?;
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

fn image_inside_page(bbox: BBox, width: f64, height: f64) -> bool {
    const TOLERANCE: f64 = 4.0;
    bbox[0] >= -TOLERANCE
        && bbox[1] >= -TOLERANCE
        && bbox[2] <= width + TOLERANCE
        && bbox[3] <= height + TOLERANCE
}

fn object_bbox(object: &PdfPageObject<'_>, space: PageSpace) -> Option<BBox> {
    let bounds = object.bounds().ok()?;
    let raw = space.raw_rect_to_bbox(
        f64::from(bounds.left().value),
        f64::from(bounds.bottom().value),
        f64::from(bounds.right().value),
        f64::from(bounds.top().value),
    );
    let bbox = space.to_canonical_bbox(raw);
    bbox.iter().all(|value| value.is_finite()).then_some(bbox)
}
