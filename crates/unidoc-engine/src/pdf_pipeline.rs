//! Per-page PDF parsing pipeline: born-digital pages through PDFium/layout,
//! scanned pages through rendered OCR or a page-image fallback.

use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, ImageFormat, RgbImage};
use unidoc_layout::blocks::{classify_lines, separate_furniture};
use unidoc_layout::columns::reading_order;
use unidoc_layout::lines::lines_from_chars;
use unidoc_layout::ocr_layout::{ocr_blocks, OcrLayoutContext, OcrLineInput, RectMap};
use unidoc_layout::ocr_tables::detect_raster_tables;
use unidoc_layout::point_in_bbox;
use unidoc_layout::tables::extract_vector_tables;
use unidoc_model::{BBox, Block, BlockKind, Document, ImageAsset, Page, TextLine};
use unidoc_ocr::{resolve_models_dir, OcrEngine, OcrLine};
use unidoc_pdf::{ExtractedImage, PdfChar, PdfDoc, PdfError};

use crate::background::render_background;
use crate::{EngineError, ParseOptions, OCR_MIN_CHARS};

/// Maximum long side of the page bitmap rendered for OCR or page-image
/// fallback; larger pages get a proportionally reduced DPI.
const OCR_MAX_LONG_SIDE: f64 = 3500.0;
/// Minimum width and height (PDF points) of an embedded image worth keeping.
const MIN_IMAGE_SIDE: f64 = 8.0;
/// Images covering at least this share of the page are treated as a scan
/// background / watermark when the page has a real text layer.
const FULL_PAGE_IMAGE_AREA_RATIO: f64 = 0.85;
/// Padding around table bounding boxes when dropping table characters.
const TABLE_BBOX_PAD: f64 = 1.0;

struct DigitalPage {
    width: f64,
    height: f64,
    /// Raw text lines before cross-page furniture removal.
    raw_lines: Vec<TextLine>,
    tables: Vec<Block>,
    image_blocks: Vec<Block>,
    background: Option<ImageAsset>,
}

enum PageWork {
    Digital(DigitalPage),
    Ocr { width: f64, height: f64 },
}

/// Parse a PDF into a [`Document`].
///
/// Each page is routed independently: a page with at least [`OCR_MIN_CHARS`]
/// non-whitespace characters takes the digital path (vector tables, text
/// lines/blocks, embedded images, vector background); otherwise it is
/// rendered and OCR'd, or kept as a single page image when OCR is disabled.
/// `opts.force_ocr` sends every page through OCR. OCR models are loaded at
/// most once per document and only when a scanned page is encountered.
pub fn parse_pdf(path: &Path, opts: &ParseOptions) -> Result<Document, EngineError> {
    let pdf = PdfDoc::open(path).map_err(map_pdf_error)?;
    let page_count = pdf.page_count();
    let mut works: Vec<PageWork> = Vec::with_capacity(page_count);

    for index in 0..page_count {
        let (width, height) = pdf.page_size(index).map_err(map_pdf_error)?;
        let chars = pdf.chars(index).map_err(map_pdf_error)?;
        let text_chars = non_ws_chars(&chars);
        let needs_ocr = opts.force_ocr || text_chars < OCR_MIN_CHARS;
        if needs_ocr {
            works.push(PageWork::Ocr { width, height });
            continue;
        }

        let graphics = pdf.graphics(index).map_err(map_pdf_error)?;
        let tables = extract_vector_tables(&graphics, &chars, width, height);
        let table_boxes: Vec<BBox> = tables.iter().map(|block| block.bbox).collect();
        let filtered_chars: Vec<PdfChar> = chars
            .into_iter()
            .filter(|ch| !char_inside_tables(ch, &table_boxes))
            .collect();
        let raw_lines = lines_from_chars(&filtered_chars);

        let extracted_images = pdf.images(index).map_err(map_pdf_error)?;
        let image_bboxes: Vec<BBox> = extracted_images
            .iter()
            .map(|image| image.bbox)
            .filter(|bbox| bbox.iter().all(|value| value.is_finite()))
            .collect();
        let page_area = (width * height).max(1.0);
        let mut image_blocks = Vec::new();
        for image in extracted_images {
            if keep_image(&image, &table_boxes, page_area, text_chars) {
                image_blocks.push(image_block(image));
            }
        }

        let background = if graphics.is_empty() {
            None
        } else {
            render_background(&graphics, &image_bboxes, width, height)
        };

        works.push(PageWork::Digital(DigitalPage {
            width,
            height,
            raw_lines,
            tables,
            image_blocks,
            background,
        }));
    }

    // Running headers/footers and page numbers are identified across all
    // digital pages together; OCR pages are not part of this comparison.
    let mut raw_pages_lines: Vec<Vec<TextLine>> = Vec::new();
    let mut digital_heights: Vec<f64> = Vec::new();
    for work in &mut works {
        if let PageWork::Digital(digital) = work {
            raw_pages_lines.push(std::mem::take(&mut digital.raw_lines));
            digital_heights.push(digital.height);
        }
    }
    let (cleaned_lines, furniture_blocks) = if raw_pages_lines.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        separate_furniture(raw_pages_lines, &digital_heights)
    };

    let mut ocr_engine: Option<OcrEngine> = None;
    let mut pages: Vec<Page> = Vec::with_capacity(page_count);
    let mut scanned = false;
    let mut digital_index = 0usize;

    for (index, work) in works.into_iter().enumerate() {
        match work {
            PageWork::Digital(digital) => {
                let lines = cleaned_lines
                    .get(digital_index)
                    .cloned()
                    .unwrap_or_default();
                let furniture = furniture_blocks
                    .get(digital_index)
                    .cloned()
                    .unwrap_or_default();
                digital_index += 1;

                let mut blocks = classify_lines(&lines, digital.width, digital.height);
                blocks.extend(digital.tables);
                blocks.extend(digital.image_blocks);
                let blocks = reading_order(blocks, digital.width);
                pages.push(Page {
                    number: index + 1,
                    width: digital.width,
                    height: digital.height,
                    blocks,
                    furniture,
                    background: digital.background,
                });
            }
            PageWork::Ocr { width, height } => {
                scanned = true;
                let page = parse_ocr_page(&pdf, index, width, height, opts, &mut ocr_engine)?;
                pages.push(page);
            }
        }
    }

    let mut document = Document::new("unidoc", &path.to_string_lossy());
    document.title = pdf.title();
    document.scanned = scanned;
    document.pages = pages;
    Ok(document)
}

fn parse_ocr_page(
    pdf: &PdfDoc,
    index: usize,
    width: f64,
    height: f64,
    opts: &ParseOptions,
    ocr_engine: &mut Option<OcrEngine>,
) -> Result<Page, EngineError> {
    let dpi = effective_ocr_dpi(width, height, opts.ocr_dpi);
    let rendered = pdf.render(index, dpi).map_err(map_pdf_error)?;

    if !opts.ocr_enabled {
        let block = page_image_block(&rendered, width, height)?;
        return Ok(Page {
            number: index + 1,
            width,
            height,
            blocks: vec![block],
            furniture: Vec::new(),
            background: None,
        });
    }

    if ocr_engine.is_none() {
        let models_dir =
            resolve_models_dir(opts.models_dir.as_deref()).map_err(EngineError::from_ocr)?;
        let engine = OcrEngine::load(&models_dir).map_err(EngineError::from_ocr)?;
        *ocr_engine = Some(engine);
    }
    let engine = ocr_engine
        .as_ref()
        .expect("OCR engine is loaded before inference");

    let recognized = engine.lines(&rendered).map_err(EngineError::from_ocr)?;
    let image_width = f64::from(rendered.width());
    let image_height = f64::from(rendered.height());
    let map = RectMap {
        sx: width / image_width,
        sy: height / image_height,
        ox: 0.0,
        oy: 0.0,
    };
    let ctx = OcrLayoutContext {
        image: &rendered,
        page_width: width,
        page_height: height,
        map,
    };
    let inputs: Vec<OcrLineInput> = recognized.into_iter().map(ocr_line_input).collect();
    let (mut blocks, used) = detect_raster_tables(&rendered, &inputs, &ctx);
    let remaining = unconsumed_lines(inputs, &used);
    blocks.extend(ocr_blocks(&remaining, &ctx));

    let blocks = if has_text_content(&blocks) {
        reading_order(blocks, width)
    } else {
        vec![page_image_block(&rendered, width, height)?]
    };

    Ok(Page {
        number: index + 1,
        width,
        height,
        blocks,
        furniture: Vec::new(),
        background: None,
    })
}

/// Count characters that carry visible text: whitespace and control
/// characters (including PDFium's synthetic break/space markers) are ignored.
fn non_ws_chars(chars: &[PdfChar]) -> usize {
    chars
        .iter()
        .map(|ch| {
            ch.text
                .chars()
                .filter(|c| !c.is_whitespace() && !c.is_control())
                .count()
        })
        .sum()
}

fn char_inside_tables(ch: &PdfChar, table_boxes: &[BBox]) -> bool {
    if table_boxes.is_empty() {
        return false;
    }
    let [x0, top, x1, bottom] = ch.bbox;
    let cx = (x0 + x1) / 2.0;
    let cy = (top + bottom) / 2.0;
    table_boxes
        .iter()
        .any(|bbox| point_in_bbox(bbox, cx, cy, TABLE_BBOX_PAD))
}

fn keep_image(
    image: &ExtractedImage,
    table_boxes: &[BBox],
    page_area: f64,
    text_chars: usize,
) -> bool {
    let [x0, top, x1, bottom] = image.bbox;
    if ![x0, top, x1, bottom].iter().all(|value| value.is_finite()) {
        return false;
    }
    let width = x1 - x0;
    let height = bottom - top;
    if width < MIN_IMAGE_SIDE || height < MIN_IMAGE_SIDE {
        return false;
    }
    let cx = (x0 + x1) / 2.0;
    let cy = (top + bottom) / 2.0;
    if table_boxes
        .iter()
        .any(|bbox| point_in_bbox(bbox, cx, cy, TABLE_BBOX_PAD))
    {
        return false;
    }
    if text_chars >= OCR_MIN_CHARS && width * height >= FULL_PAGE_IMAGE_AREA_RATIO * page_area {
        return false;
    }
    true
}

fn image_block(image: ExtractedImage) -> Block {
    let mut block = Block::new(BlockKind::Image, image.bbox);
    block.image = Some(ImageAsset {
        data: image.png,
        ext: "png".to_string(),
        width: image.width,
        height: image.height,
    });
    block
}

fn page_image_block(
    rendered: &RgbImage,
    page_width: f64,
    page_height: f64,
) -> Result<Block, EngineError> {
    let mut block = Block::new(BlockKind::Image, [0.0, 0.0, page_width, page_height]);
    block.image = Some(rgb_image_asset(rendered)?);
    Ok(block)
}

fn rgb_image_asset(image: &RgbImage) -> Result<ImageAsset, EngineError> {
    let mut png = Vec::new();
    DynamicImage::ImageRgb8(image.clone())
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|err| EngineError::Io(format!("cannot encode PNG: {err}")))?;
    Ok(ImageAsset {
        data: png,
        ext: "png".to_string(),
        width: image.width(),
        height: image.height(),
    })
}

fn effective_ocr_dpi(width: f64, height: f64, requested: f32) -> f32 {
    if !requested.is_finite() || requested <= 0.0 {
        return requested;
    }
    let long_pt = width.max(height);
    if !(long_pt.is_finite() && long_pt > 0.0) {
        return requested;
    }
    let max_dpi = OCR_MAX_LONG_SIDE * 72.0 / long_pt;
    if f64::from(requested) > max_dpi {
        max_dpi as f32
    } else {
        requested
    }
}

fn ocr_line_input(line: OcrLine) -> OcrLineInput {
    OcrLineInput {
        text: line.text,
        bbox: line.bbox,
        quad: line.quad,
        angle: line.angle,
        confidence: line.confidence,
    }
}

fn unconsumed_lines(inputs: Vec<OcrLineInput>, used: &[usize]) -> Vec<OcrLineInput> {
    if used.is_empty() {
        return inputs;
    }
    let mut consumed = vec![false; inputs.len()];
    for &index in used {
        if let Some(slot) = consumed.get_mut(index) {
            *slot = true;
        }
    }
    inputs
        .into_iter()
        .enumerate()
        .filter_map(|(index, line)| (!consumed[index]).then_some(line))
        .collect()
}

fn has_text_content(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| {
        if !block.text.trim().is_empty() {
            return true;
        }
        block.table.as_ref().is_some_and(|table| {
            table
                .rows
                .iter()
                .flatten()
                .any(|cell| !cell.trim().is_empty())
        })
    })
}

fn map_pdf_error(err: PdfError) -> EngineError {
    let message = match err {
        PdfError::Password => {
            "PDF is password-protected; remove the password and try again".to_string()
        }
        PdfError::Io(detail) | PdfError::Open(detail) => {
            format!("cannot read PDF: {detail}")
        }
        other => other.to_string(),
    };
    // PDFium error displays can span multiple lines; keep CLI errors on one line.
    let message = message.split_whitespace().collect::<Vec<_>>().join(" ");
    EngineError::Input(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_dpi_caps_long_side_at_3500_pixels() {
        // A4 at 200 dpi stays untouched (2339 px long side).
        assert_eq!(effective_ocr_dpi(595.28, 841.89, 200.0), 200.0);
        // A 2000 pt long side would be 5556 px at 200 dpi -> capped at 126 dpi.
        let dpi = effective_ocr_dpi(2000.0, 1000.0, 200.0);
        assert!((dpi - 126.0).abs() < 1e-3, "dpi = {dpi}");
        let long_px = (2000.0 * f64::from(dpi) / 72.0).round();
        assert!(long_px <= 3500.0, "long_px = {long_px}");
        // Invalid DPI values pass through so render reports the error.
        assert_eq!(effective_ocr_dpi(595.28, 841.89, -1.0), -1.0);
        assert!(effective_ocr_dpi(595.28, 841.89, f32::NAN).is_nan());
    }

    #[test]
    fn non_ws_chars_ignores_whitespace_and_control_markers() {
        let ch = |text: &str| PdfChar {
            text: text.to_string(),
            bbox: [0.0, 0.0, 1.0, 1.0],
            font_name: String::new(),
            font_size: 1.0,
            bold: false,
            italic: false,
            underline: false,
            color: String::new(),
        };
        let chars = vec![ch("A"), ch(" "), ch("\r"), ch("\n"), ch("б"), ch("")];
        assert_eq!(non_ws_chars(&chars), 2);
    }

    #[test]
    fn unconsumed_lines_filters_used_indices_and_ignores_out_of_range() {
        let input = |text: &str| OcrLineInput {
            text: text.to_string(),
            bbox: [0.0, 0.0, 10.0, 10.0],
            quad: [[0.0; 2]; 4],
            angle: 0.0,
            confidence: 0.9,
        };
        let lines = vec![input("a"), input("b"), input("c")];
        let remaining = unconsumed_lines(lines.clone(), &[1, 99]);
        assert_eq!(
            remaining
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "c"]
        );
        let untouched = unconsumed_lines(lines, &[]);
        assert_eq!(untouched.len(), 3);
    }

    #[test]
    fn text_content_check_includes_table_cells() {
        assert!(!has_text_content(&[]));
        let mut table = Block::new(BlockKind::Table, [0.0, 0.0, 10.0, 10.0]);
        table.table = Some(unidoc_model::Table {
            rows: vec![vec![String::new(), "  ".to_string()]],
            ..Default::default()
        });
        assert!(!has_text_content(std::slice::from_ref(&table)));
        table.table.as_mut().unwrap().rows[0][1] = "Value".to_string();
        assert!(has_text_content(&[table]));
        assert!(has_text_content(&[Block::paragraph("Hello", [0.0; 4])]));
    }

    #[test]
    fn pdf_errors_are_mapped_to_single_line_input_errors() {
        let open = map_pdf_error(PdfError::Open(
            "file.pdf: PdfiumLibraryInternalError(\n    FormatError,\n)".to_string(),
        ));
        assert!(matches!(open, EngineError::Input(_)));
        assert_eq!(
            open.to_string(),
            "cannot read PDF: file.pdf: PdfiumLibraryInternalError( FormatError, )"
        );
        let password = map_pdf_error(PdfError::Password);
        assert_eq!(
            password.to_string(),
            "PDF is password-protected; remove the password and try again"
        );
    }
}
