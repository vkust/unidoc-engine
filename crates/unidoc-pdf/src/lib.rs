//! UniDoc PDFium layer: document metadata, page sizes, characters, vector
//! graphics, raster images and page/region rasterization.
//!
//! PDFium is bound once per process. With the `pdfium-bundled/bundled`
//! feature the library is embedded in the binary and extracted to the cache
//! directory on first use, so no network access is needed at runtime. Set
//! `PDFIUM_PATH` to load a specific library file instead.

#![forbid(unsafe_code)]

mod chars;
mod graphics;
mod images;
mod space;

use std::path::Path;
use std::sync::OnceLock;

use image::{DynamicImage, RgbImage};
use pdfium_render::prelude::{
    PdfBitmap, PdfBitmapFormat, PdfDocument, PdfDocumentMetadataTagType, PdfPage, PdfPageIndex,
    PdfRenderConfig, Pdfium, PdfiumError, PdfiumInternalError,
};
use space::{rotate_bbox, PageSpace};
use unidoc_model::BBox;

pub use unidoc_types::{ExtractedImage, GraphicKind, GraphicPrimitive, PdfChar};

/// Maximum bitmap side accepted by [`PdfDoc::render`] and
/// [`PdfDoc::render_region`].
const MAX_RENDER_SIDE: f64 = 65_535.0;
/// Maximum number of pixels accepted by [`PdfDoc::render`] and
/// [`PdfDoc::render_region`].
const MAX_RENDER_PIXELS: f64 = 150_000_000.0;

/// Errors returned by the PDF layer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PdfError {
    /// The input file is missing or could not be read.
    #[error("cannot read PDF: {0}")]
    Io(String),
    /// The PDF is encrypted or requires a password.
    #[error("PDF is encrypted and requires a password")]
    Password,
    /// The PDF could not be opened or parsed.
    #[error("cannot open PDF: {0}")]
    Open(String),
    /// The requested 0-based page index does not exist.
    #[error("page index {0} is out of range")]
    Page(usize),
    /// The page could not be rendered into an image.
    #[error("cannot render PDF page: {0}")]
    Render(String),
    /// PDF content could not be decoded.
    #[error("cannot decode PDF content: {0}")]
    Decode(String),
}

static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();

fn pdfium() -> Result<&'static Pdfium, String> {
    PDFIUM
        .get_or_init(|| init_pdfium().map_err(|err| err.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

/// File name of the PDFium shared library on this platform.
fn pdfium_library_name() -> String {
    format!(
        "{}pdfium{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )
}

/// PDFium library shipped next to the executable, if any.
fn sibling_pdfium() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join(pdfium_library_name());
    candidate.is_file().then_some(candidate)
}

fn init_pdfium() -> Result<Pdfium, String> {
    let explicit = std::env::var_os("PDFIUM_PATH")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);

    if let Some(path) = explicit {
        return Pdfium::bind_to_library(&path)
            .map(Pdfium::new)
            .map_err(|err| format!("cannot bind PDFium from {}: {err}", path.display()));
    }

    // A PDFium library deployed next to the executable (packaged builds ship
    // one next to the ONNX Runtime DLLs) is loaded directly; this skips the
    // per-launch cache verification of the embedded copy below.
    if let Some(path) = sibling_pdfium() {
        return Pdfium::bind_to_library(&path)
            .map(Pdfium::new)
            .map_err(|err| format!("cannot bind PDFium from {}: {err}", path.display()));
    }

    // The `bundled` feature of pdfium-bundled embeds libpdfium into the
    // binary, so deployed executables work offline on first run. The library
    // is extracted to the user cache directory on first bind.
    //
    // `ensure_pdfium_bundled` verifies the cached file against the pinned
    // SHA-256; binding that path directly avoids a second full read + hash
    // that `bind_bundled` performs on the same file in the same call.
    let path = pdfium_bundled::ensure_pdfium_bundled()
        .map_err(|err| format!("cannot initialize PDFium (pdfium-bundled): {err}"))?;
    Pdfium::bind_to_library(&path)
        .map(Pdfium::new)
        .map_err(|err| {
            format!(
                "cannot initialize PDFium (pdfium-bundled): cannot bind {}: {err}",
                path.display()
            )
        })
}

/// An opened PDF document backed by PDFium.
pub struct PdfDoc {
    document: PdfDocument<'static>,
    title: String,
}

impl PdfDoc {
    /// Open a PDF from disk.
    ///
    /// Missing/unreadable files yield [`PdfError::Io`]; corrupt or non-PDF
    /// input yields [`PdfError::Open`]; password-protected documents yield
    /// [`PdfError::Password`].
    pub fn open(path: &Path) -> Result<PdfDoc, PdfError> {
        let bytes = std::fs::read(path)
            .map_err(|err| PdfError::Io(format!("{}: {err}", path.display())))?;

        let pdfium = pdfium().map_err(PdfError::Open)?;
        let document = pdfium
            .load_pdf_from_byte_vec(bytes, None)
            .map_err(|err| match &err {
                PdfiumError::PdfiumLibraryInternalError(
                    PdfiumInternalError::PasswordError | PdfiumInternalError::SecurityError,
                ) => PdfError::Password,
                PdfiumError::IoError(io) => PdfError::Io(format!("{}: {io}", path.display())),
                _ => PdfError::Open(format!("{}: {err}", path.display())),
            })?;

        let title = document_title(&document, path);

        Ok(PdfDoc { document, title })
    }

    /// Document title from the `Info` dictionary, or an empty string.
    pub fn title(&self) -> String {
        self.title.clone()
    }

    /// Number of pages in the document.
    pub fn page_count(&self) -> usize {
        usize::try_from(self.document.pages().len()).unwrap_or(0)
    }

    /// Page width and height in PDF points (0-based page index).
    pub fn page_size(&self, page: usize) -> Result<(f64, f64), PdfError> {
        let page = self.page(page)?;
        let space = PageSpace::for_page(&page)?;
        Ok((space.width, space.height))
    }

    /// Extract characters of a page in PDFium content-stream order
    /// (0-based page index).
    ///
    /// PDFium also emits generated characters (synthetic word spaces, line
    /// breaks); those are included and may have an empty `font_name` and a
    /// degenerate zero-size `bbox`.
    pub fn chars(&self, page: usize) -> Result<Vec<PdfChar>, PdfError> {
        let page = self.page(page)?;
        let space = PageSpace::for_page(&page)?;
        chars::extract_chars(&page, space)
    }

    /// Extract vector path primitives (lines, rectangles and curves) of a
    /// page (0-based page index).
    ///
    /// Bounding boxes are `[x0, top, x1, bottom]` in PDF points with a
    /// top-left origin. Text and image objects are ignored.
    pub fn graphics(&self, page: usize) -> Result<Vec<GraphicPrimitive>, PdfError> {
        let page_ref = self.page(page)?;
        let space = PageSpace::for_page(&page_ref)?;
        graphics::extract_graphics(&page_ref, space)
    }

    /// Extract embedded raster images of a page (0-based page index).
    ///
    /// Each image is returned with its bounding box in top-left-origin PDF
    /// points and PNG-encoded pixels. Image objects that cannot be decoded
    /// from their embedded bitmap are rendered from the page at 150 dpi.
    pub fn images(&self, page: usize) -> Result<Vec<ExtractedImage>, PdfError> {
        let page_ref = self.page(page)?;
        let space = PageSpace::for_page(&page_ref)?;
        images::extract_images(self, page, &page_ref, space)
    }

    /// Bounding boxes of raster image objects of a page (top-left origin PDF
    /// points), without decoding their pixels. Used for cheap page routing.
    pub fn image_boxes(&self, page: usize) -> Result<Vec<BBox>, PdfError> {
        let page_ref = self.page(page)?;
        let space = PageSpace::for_page(&page_ref)?;
        Ok(images::image_boxes(&page_ref, space))
    }

    /// Render a page into an RGB image at `dpi` dots per inch.
    ///
    /// The bitmap is cleared to white before drawing so transparent areas and
    /// glyph antialiasing compose onto a paper background.
    pub fn render(&self, page: usize, dpi: f32) -> Result<RgbImage, PdfError> {
        let page_ref = self.page(page)?;
        let space = PageSpace::for_page(&page_ref)?;
        let image = render_native(&page_ref, page, dpi)?;
        if space.canonical_rotation() == 0 && space.page_rotation() != 0 {
            return Ok(rotate_rgb(&image, (360 - space.page_rotation()) % 360));
        }
        Ok(image)
    }

    /// Render a rectangular region of a page (top-left-origin PDF points) into
    /// an RGB image at `dpi` dots per inch.
    ///
    /// The region is placed at the top-left of the output bitmap and the
    /// bitmap is cleared to white before drawing. An empty or non-finite
    /// `bbox`, an invalid `dpi` or a region larger than the render limits
    /// yields [`PdfError::Render`].
    pub fn render_region(&self, page: usize, bbox: BBox, dpi: f32) -> Result<RgbImage, PdfError> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err(PdfError::Render(format!("invalid dpi {dpi}")));
        }

        let [x0, y0, x1, y1] = bbox;
        if ![x0, y0, x1, y1].iter().all(|value| value.is_finite()) || x1 <= x0 || y1 <= y0 {
            return Err(PdfError::Render(format!("invalid region bbox {bbox:?}")));
        }

        let page_ref = self.page(page)?;
        let space = PageSpace::for_page(&page_ref)?;
        if space.canonical_rotation() == 0 && space.page_rotation() != 0 {
            let display_bbox = rotate_bbox(
                bbox,
                space.page_rotation(),
                space.raw_width(),
                space.raw_height(),
            );
            let image = render_region_native(&page_ref, page, display_bbox, dpi)?;
            return Ok(rotate_rgb(&image, (360 - space.page_rotation()) % 360));
        }
        render_region_native(&page_ref, page, bbox, dpi)
    }

    fn page(&self, index: usize) -> Result<PdfPage<'static>, PdfError> {
        let count = self.page_count();
        if index >= count {
            return Err(PdfError::Page(index));
        }
        let index = PdfPageIndex::try_from(index).map_err(|_| PdfError::Page(index))?;
        self.document
            .pages()
            .get(index)
            .map_err(|_| PdfError::Page(index as usize))
    }
}

fn render_native(page_ref: &PdfPage<'_>, page: usize, dpi: f32) -> Result<RgbImage, PdfError> {
    if !dpi.is_finite() || dpi <= 0.0 {
        return Err(PdfError::Render(format!("invalid dpi {dpi}")));
    }

    let width_pt = page_ref.width().value as f64;
    let height_pt = page_ref.height().value as f64;
    let width = (width_pt * f64::from(dpi) / 72.0).round();
    let height = (height_pt * f64::from(dpi) / 72.0).round();

    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err(PdfError::Render(format!(
            "page {page} has invalid pixel size {width}x{height} at {dpi} dpi"
        )));
    }

    // Guard against absurd DPI values exhausting memory before PDFium
    // tries to allocate the bitmap.
    if width > MAX_RENDER_SIDE || height > MAX_RENDER_SIDE || width * height > MAX_RENDER_PIXELS {
        return Err(PdfError::Render(format!(
            "page {page} is too large to render: {}x{} pixels at {dpi} dpi",
            width as i64, height as i64
        )));
    }

    let (width, height) = (width as i32, height as i32);
    let config = PdfRenderConfig::new().set_target_size(width, height);
    let bitmap = page_ref
        .render_with_config(&config)
        .map_err(|err| PdfError::Render(format!("page {page}: {err}")))?;

    rgb_from_bitmap(&bitmap, page)
}

fn render_region_native(
    page_ref: &PdfPage<'_>,
    page: usize,
    bbox: BBox,
    dpi: f32,
) -> Result<RgbImage, PdfError> {
    let [x0, y0, x1, y1] = bbox;
    let scale = f64::from(dpi) / 72.0;
    let width = ((x1 - x0) * scale).round();
    let height = ((y1 - y0) * scale).round();

    if !width.is_finite()
        || !height.is_finite()
        || width < 1.0
        || height < 1.0
        || width > MAX_RENDER_SIDE
        || height > MAX_RENDER_SIDE
        || width * height > MAX_RENDER_PIXELS
    {
        return Err(PdfError::Render(format!(
            "region {bbox:?} of page {page} has invalid pixel size {width}x{height} at {dpi} dpi"
        )));
    }

    let width_px = width as i32;
    let height_px = height as i32;

    // Pre-fill the backing buffer with opaque white so transparency
    // composites onto paper even when the region extends beyond the page.
    let mut pixels = vec![0xFF_u8; (width_px as usize) * (height_px as usize) * 4];
    let config = PdfRenderConfig::new()
        .clear_before_rendering(false)
        .scale_page_by_factor(dpi / 72.0)
        .set_origin(
            (-(x0 * scale).round()) as i32,
            (-(y0 * scale).round()) as i32,
        );

    let mut bitmap = PdfBitmap::from_bytes(width_px, height_px, PdfBitmapFormat::BGRA, &mut pixels)
        .map_err(|err| {
            PdfError::Render(format!("page {page}: cannot allocate region bitmap: {err}"))
        })?;

    page_ref
        .render_into_bitmap_with_config(&mut bitmap, &config)
        .map_err(|err| PdfError::Render(format!("page {page}: {err}")))?;

    rgb_from_bitmap(&bitmap, page)
}

fn rotate_rgb(image: &RgbImage, clockwise: u16) -> RgbImage {
    let dynamic = DynamicImage::ImageRgb8(image.clone());
    let rotated = match clockwise % 360 {
        90 => dynamic.rotate90(),
        180 => dynamic.rotate180(),
        270 => dynamic.rotate270(),
        _ => dynamic,
    };
    rotated.to_rgb8()
}

fn rgb_from_bitmap(bitmap: &PdfBitmap<'_>, page: usize) -> Result<RgbImage, PdfError> {
    let (actual_width, actual_height) = (bitmap.width(), bitmap.height());
    if actual_width <= 0 || actual_height <= 0 {
        return Err(PdfError::Render(format!(
            "page {page}: renderer returned an empty bitmap ({actual_width}x{actual_height})"
        )));
    }

    let rgba = bitmap.as_rgba_bytes();
    let expected = (actual_width as usize)
        .checked_mul(actual_height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .unwrap_or(0);
    if rgba.len() < expected {
        return Err(PdfError::Render(format!(
            "page {page}: bitmap buffer is {} bytes, expected {expected}",
            rgba.len()
        )));
    }

    let mut rgb = Vec::with_capacity(expected / 4 * 3);
    for pixel in rgba[..expected].as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }

    RgbImage::from_raw(actual_width as u32, actual_height as u32, rgb).ok_or_else(|| {
        PdfError::Render(format!(
            "page {page}: cannot build {actual_width}x{actual_height} RGB image"
        ))
    })
}

fn document_title(document: &PdfDocument<'_>, path: &Path) -> String {
    if let Some(tag) = document.metadata().get(PdfDocumentMetadataTagType::Title) {
        let title = tag.value().trim_matches('\0').trim();
        if !title.is_empty() {
            return title.to_string();
        }
    }
    // PDFium had no usable title; fall back to lopdf parsing the Info
    // dictionary. Re-read the file only in this rare case to keep the large
    // PDF buffer single-copy.
    std::fs::read(path)
        .ok()
        .and_then(|bytes| title_from_lopdf(&bytes))
        .unwrap_or_default()
}

fn title_from_lopdf(bytes: &[u8]) -> Option<String> {
    let document = lopdf::Document::load_mem(bytes).ok()?;
    let info = document.trailer.get(b"Info").ok()?;
    let info = dereference(&document, info);
    let info = info.as_dict().ok()?;
    let title = info.get(b"Title").ok()?;
    let title = dereference(&document, title);
    let text = lopdf::decode_text_string(title).ok()?;
    let text = text.trim_matches('\0').trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn dereference<'a>(document: &'a lopdf::Document, object: &'a lopdf::Object) -> &'a lopdf::Object {
    match object {
        lopdf::Object::Reference(id) => document.get_object(*id).unwrap_or(object),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name)
    }

    #[test]
    fn lopdf_fallback_reads_title() {
        let bytes = std::fs::read(fixture("corpus/01_digital_report.pdf")).unwrap();
        assert_eq!(
            title_from_lopdf(&bytes).as_deref(),
            Some("Annual Service Report")
        );
    }

    #[test]
    fn lopdf_fallback_rejects_non_pdf() {
        assert_eq!(title_from_lopdf(b"not a pdf"), None);
    }
}
