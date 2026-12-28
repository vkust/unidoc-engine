//! Per-page PDF parsing pipeline: born-digital pages through PDFium/layout,
//! scanned pages through rendered OCR or a page-image fallback.

use std::path::Path;

use image::RgbImage;
use unidoc_layout::blocks::{classify_lines, separate_furniture};
use unidoc_layout::columns::reading_order;
use unidoc_layout::lines::lines_from_chars_in_page;
use unidoc_layout::ocr_layout::{OcrLayoutContext, RectMap};
use unidoc_layout::point_in_bbox;
use unidoc_layout::tables::extract_vector_tables;
use unidoc_model::{BBox, Block, BlockKind, Document, ImageAsset, Page, TextLine};
use unidoc_ocr::{resolve_models_dir, OcrEngine};
use unidoc_pdf::{PdfDoc, PdfError};
use unidoc_types::{ExtractedImage, GraphicKind, GraphicPrimitive, PdfChar};

use crate::background::render_background;
use crate::ocr_support::{
    has_text_content, ocr_decoration_background, ocr_page_content, rgb_image_asset,
};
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
    /// Raster figures and rendered vector figure regions. Text blocks whose
    /// centres fall inside their expanded box are figure labels, not body text.
    /// Rendered formula regions are excluded so an adjacent prose line above a
    /// formula is not swallowed.
    label_boxes: Vec<BBox>,
    background: Option<ImageAsset>,
}

enum PageWork {
    Digital(DigitalPage),
    Ocr { width: f64, height: f64 },
}

/// OCR output of one scanned page before cross-page furniture removal and
/// block grouping.
struct OcrPage {
    width: f64,
    height: f64,
    /// Styled OCR text lines (outside raster tables).
    lines: Vec<TextLine>,
    tables: Vec<Block>,
    image_blocks: Vec<Block>,
    /// Non-text scan decorations (stamps, handwritten signatures, rules).
    background: Option<ImageAsset>,
}

/// A low-text page is treated as a scan when a raster image covers at least
/// this share of the page and the document is not mostly digital.
const SCAN_IMAGE_MIN_AREA_RATIO: f64 = 0.5;
/// Inside a mostly-digital document, only a near-full-page raster is treated
/// as a scanned insert; partial-page figures with short captions stay digital.
const SCAN_INSERT_IMAGE_MIN_AREA_RATIO: f64 = 0.75;
/// Pages with at least this many digital characters (covers, short captions,
/// signatures) stay on the digital path even with a small raster figure.
const SPARSE_DIGITAL_MIN_TEXT_CHARS: usize = 16;

fn max_image_area_ratio(image_boxes: &[BBox], page_area: f64) -> f64 {
    if !(page_area.is_finite() && page_area > 0.0) {
        return 0.0;
    }
    image_boxes
        .iter()
        .filter_map(|bbox| {
            if !bbox.iter().all(|value| value.is_finite()) {
                return None;
            }
            let width = (bbox[2] - bbox[0]).max(0.0);
            let height = (bbox[3] - bbox[1]).max(0.0);
            let ratio = width * height / page_area;
            ratio.is_finite().then_some(ratio)
        })
        .fold(0.0, f64::max)
}

/// True when a low-text page actually looks like a scan: it has raster image
/// content covering a large share of the page, is not carrying meaningful
/// digital text of its own, and belongs to a scan document (or has a
/// near-full-page scan image inside an otherwise digital document). Blank,
/// short-text/cover/caption born-digital pages and vector-only figure pages
/// never load OCR models. Pages with [`OCR_MIN_CHARS`] or more characters are
/// already routed to the digital path before this check; the remaining
/// threshold is [`SPARSE_DIGITAL_MIN_TEXT_CHARS`].
fn page_looks_like_scan(
    text_chars: usize,
    image_boxes: &[BBox],
    page_area: f64,
    mostly_digital: bool,
) -> bool {
    if text_chars >= SPARSE_DIGITAL_MIN_TEXT_CHARS || image_boxes.is_empty() {
        return false;
    }
    let ratio = max_image_area_ratio(image_boxes, page_area);
    if mostly_digital {
        ratio >= SCAN_INSERT_IMAGE_MIN_AREA_RATIO
    } else {
        ratio >= SCAN_IMAGE_MIN_AREA_RATIO
    }
}

/// Parse a PDF into a [`Document`].
///
/// Each page is routed independently: pages with at least [`OCR_MIN_CHARS`]
/// non-whitespace characters take the digital path (vector tables, text
/// lines/blocks, embedded images, vector background). Sparse/blank digital
/// pages with no scan-like raster content also stay digital and never load
/// OCR models. Low-text pages that look like scans (large raster image,
/// especially in an all-scan document) are rendered and OCR'd, or kept as a
/// single page image when OCR is disabled. `opts.force_ocr` sends every page
/// through OCR. OCR models are loaded at most once per document and only when
/// a scanned page is actually encountered.
pub fn parse_pdf(path: &Path, opts: &ParseOptions) -> Result<Document, EngineError> {
    let pdf = PdfDoc::open(path).map_err(map_pdf_error)?;
    let page_count = pdf.page_count();
    // Computed lazily only when a low-text page with a large raster image is
    // encountered, so ordinary digital/scanned documents do not pay a second
    // character-extraction pass.
    let mut mostly_digital: Option<bool> = None;
    let mut works: Vec<PageWork> = Vec::with_capacity(page_count);

    for index in 0..page_count {
        let (width, height) = pdf.page_size(index).map_err(map_pdf_error)?;
        let chars = pdf.chars(index).map_err(map_pdf_error)?;
        let text_chars = non_ws_chars(&chars);
        let needs_ocr = if opts.force_ocr {
            true
        } else if text_chars >= OCR_MIN_CHARS {
            false
        } else {
            let page_area = (width * height).max(1.0);
            let image_boxes = pdf.image_boxes(index).map_err(map_pdf_error)?;
            if image_boxes.is_empty() || text_chars >= SPARSE_DIGITAL_MIN_TEXT_CHARS {
                // Blank/short digital page or vector figure page: no raster
                // scan content, keep it digital without loading OCR models.
                false
            } else {
                let mostly = match mostly_digital {
                    Some(value) => value,
                    None => {
                        // Document-level context separates a figure page
                        // inside a digital report from a cropped scan in an
                        // all-scan document.
                        let mut digital_pages = 0usize;
                        for page in 0..page_count {
                            let page_chars = pdf.chars(page).map_err(map_pdf_error)?;
                            if non_ws_chars(&page_chars) >= OCR_MIN_CHARS {
                                digital_pages += 1;
                            }
                        }
                        let value = page_count > 0 && digital_pages * 2 >= page_count;
                        mostly_digital = Some(value);
                        value
                    }
                };
                page_looks_like_scan(text_chars, &image_boxes, page_area, mostly)
            }
        };
        if needs_ocr {
            works.push(PageWork::Ocr { width, height });
            continue;
        }

        let graphics = pdf.graphics(index).map_err(map_pdf_error)?;
        let mut tables = extract_vector_tables(&graphics, &chars, width, height);
        let initial_table_boxes: Vec<BBox> = tables.iter().map(|block| block.bbox).collect();
        let extracted_images = pdf.images(index).map_err(map_pdf_error)?;
        let page_area = (width * height).max(1.0);
        let all_image_bboxes: Vec<BBox> = extracted_images
            .iter()
            .map(|image| image.bbox)
            .filter(|bbox| bbox.iter().all(|value| value.is_finite()))
            .collect();
        // Only images actually kept as figure blocks may filter text/tables.
        // A full-page searchable-scan background (or another skipped image)
        // must not erase the digital text layer or vector tables drawn over it.
        let mut kept_images: Vec<ExtractedImage> = Vec::new();
        let mut figure_boxes: Vec<BBox> = Vec::new();
        for image in extracted_images {
            if keep_image(&image, &initial_table_boxes, page_area, text_chars) {
                figure_boxes.push(image.bbox);
                kept_images.push(image);
            }
        }
        // Vector grids drawn over a raster figure are diagram boxes, not tables.
        tables.retain(|table| !table_inside_boxes(table.bbox, &figure_boxes));
        let table_boxes: Vec<BBox> = tables.iter().map(|block| block.bbox).collect();
        let graphic_regions = vector_graphic_regions(
            &graphics,
            &chars,
            &table_boxes,
            &figure_boxes,
            width,
            height,
        );
        // A large diagram can be split into two adjacent clusters (BERT
        // Figure 1); merge them so labels in the gap are also part of the
        // figure and do not contaminate column-gutter detection.
        let merged_regions = merge_figure_regions(&graphic_regions);
        let mut render_regions = merged_regions.clone();
        let label_regions = merged_regions.len();
        for formula in formula_regions(&chars, &table_boxes, &figure_boxes, width, height) {
            if !render_regions
                .iter()
                .any(|region| bbox_overlap_ratio(formula, *region) > 0.3)
            {
                render_regions.push(formula);
            }
        }
        // Render vector figures and display formulas before removing their
        // text: if rendering fails, keep the labels/tables as text instead of
        // losing both.
        let (rendered_regions, rendered_blocks) =
            render_vector_figures(&render_regions, |region| {
                let rendered = pdf.render_region(index, region, 200.0).ok()?;
                let asset = rgb_image_asset(&rendered).ok()?;
                let mut block = Block::new(BlockKind::Image, region);
                block.image = Some(asset);
                Some(block)
            });
        let mut label_boxes = figure_boxes.clone();
        label_boxes.extend(
            rendered_regions
                .iter()
                .enumerate()
                .filter_map(|(index, region)| (index < label_regions).then_some(*region)),
        );
        figure_boxes.extend(rendered_regions.iter().copied());
        // Vector grids drawn inside a rendered figure are diagram boxes, not tables.
        tables.retain(|table| !table_inside_boxes(table.bbox, &figure_boxes));
        let table_boxes: Vec<BBox> = tables.iter().map(|block| block.bbox).collect();
        let filtered_chars: Vec<PdfChar> = chars
            .iter()
            .filter(|ch| {
                !char_inside_tables(ch, &table_boxes) && !char_inside_regions(ch, &figure_boxes)
            })
            .cloned()
            .collect();
        let raw_lines = lines_from_chars_in_page(&filtered_chars, width, height);
        // A rendered vector-figure region already contains the pixels of any
        // embedded image inside it; keeping both would duplicate the chart.
        let kept_images: Vec<ExtractedImage> = kept_images
            .into_iter()
            .filter(|image| {
                !rendered_regions
                    .iter()
                    .any(|region| bbox_overlap_ratio(image.bbox, *region) >= 0.8)
            })
            .collect();
        let mut image_blocks: Vec<Block> = kept_images.into_iter().map(image_block).collect();
        image_blocks.extend(rendered_blocks);

        let background = if graphics.is_empty() {
            None
        } else {
            let mut skipped_boxes = all_image_bboxes;
            skipped_boxes.extend(rendered_regions.iter().copied());
            render_background(&graphics, &skipped_boxes, width, height)
        };

        works.push(PageWork::Digital(DigitalPage {
            width,
            height,
            raw_lines,
            tables,
            image_blocks,
            label_boxes,
            background,
        }));
    }

    // Running headers/footers and page numbers are identified across all
    // digital pages together (and separately across all OCR pages).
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

    // OCR pages are recognized first so repeated running headers/footers and
    // page numbers can be separated across the OCR pages before their
    // remaining lines are grouped into logical blocks.
    let mut ocr_engine: Option<OcrEngine> = None;
    let mut ocr_pages: Vec<OcrPage> = Vec::new();
    let mut ocr_raw_lines: Vec<Vec<TextLine>> = Vec::new();
    let mut ocr_heights: Vec<f64> = Vec::new();
    for (index, work) in works.iter().enumerate() {
        if let PageWork::Ocr { width, height } = work {
            let mut page = parse_ocr_page(&pdf, index, *width, *height, opts, &mut ocr_engine)?;
            ocr_raw_lines.push(std::mem::take(&mut page.lines));
            ocr_heights.push(page.height);
            ocr_pages.push(page);
        }
    }
    let (ocr_cleaned_lines, ocr_furniture_blocks) = if ocr_raw_lines.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        separate_furniture(ocr_raw_lines, &ocr_heights)
    };

    let mut pages: Vec<Page> = Vec::with_capacity(page_count);
    let mut scanned = false;
    let mut digital_index = 0usize;
    let mut ocr_pages_iter = ocr_pages.into_iter();
    let mut ocr_cleaned_iter = ocr_cleaned_lines.into_iter();
    let mut ocr_furniture_iter = ocr_furniture_blocks.into_iter();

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
                blocks.retain(|block| keep_block_outside_figures(block, &digital.label_boxes));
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
            PageWork::Ocr { .. } => {
                scanned = true;
                let ocr = ocr_pages_iter
                    .next()
                    .expect("OCR pages are collected in page order");
                let lines = ocr_cleaned_iter.next().unwrap_or_default();
                let furniture = ocr_furniture_iter.next().unwrap_or_default();
                let fallback_width = ocr.width;
                let fallback_height = ocr.height;
                let page = finish_ocr_page(index, ocr, lines, furniture, || {
                    let dpi = effective_ocr_dpi(fallback_width, fallback_height, opts.ocr_dpi);
                    let rendered = pdf.render(index, dpi).map_err(map_pdf_error)?;
                    page_image_block(&rendered, fallback_width, fallback_height)
                })?;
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

/// Assemble one OCR page after cross-page furniture removal.
///
/// If OCR recognized lines but `separate_furniture` moved all of them to the
/// page furniture (a page whose only text is a page number or running
/// header), no blocks remain; keep the scanned page as a full-page raster
/// image instead of emitting an empty page, matching the no-text OCR
/// fallback in [`parse_ocr_page`].
fn finish_ocr_page(
    index: usize,
    ocr: OcrPage,
    lines: Vec<TextLine>,
    furniture: Vec<Block>,
    fallback_image: impl FnOnce() -> Result<Block, EngineError>,
) -> Result<Page, EngineError> {
    let width = ocr.width;
    let height = ocr.height;
    let background = ocr.background;
    let mut blocks = classify_lines(&lines, width, height);
    blocks.extend(ocr.tables);
    blocks.extend(ocr.image_blocks);
    let mut blocks = reading_order(blocks, width);
    let background = if blocks.is_empty() {
        blocks.push(fallback_image()?);
        None
    } else {
        background
    };
    Ok(Page {
        number: index + 1,
        width,
        height,
        blocks,
        furniture,
        background,
    })
}

fn parse_ocr_page(
    pdf: &PdfDoc,
    index: usize,
    width: f64,
    height: f64,
    opts: &ParseOptions,
    ocr_engine: &mut Option<OcrEngine>,
) -> Result<OcrPage, EngineError> {
    let dpi = effective_ocr_dpi(width, height, opts.ocr_dpi);
    let rendered = pdf.render(index, dpi).map_err(map_pdf_error)?;

    if !opts.ocr_enabled {
        let block = page_image_block(&rendered, width, height)?;
        return Ok(OcrPage {
            width,
            height,
            lines: Vec::new(),
            tables: Vec::new(),
            image_blocks: vec![block],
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
    let text_boxes: Vec<BBox> = recognized
        .iter()
        .map(|line| line.bbox)
        .filter(|bbox| bbox.iter().all(|value| value.is_finite()))
        .collect();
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
    let (lines, mut tables) = ocr_page_content(&rendered, recognized, &ctx);

    if lines.is_empty() && !has_text_content(&tables) {
        tables.clear();
        return Ok(OcrPage {
            width,
            height,
            lines: Vec::new(),
            tables,
            image_blocks: vec![page_image_block(&rendered, width, height)?],
            background: None,
        });
    }
    let table_boxes: Vec<BBox> = tables
        .iter()
        .map(|block| map.to_pixel_bbox(block.bbox))
        .collect();
    let background = ocr_decoration_background(&rendered, &text_boxes, &table_boxes);

    Ok(OcrPage {
        width,
        height,
        lines,
        tables,
        image_blocks: Vec::new(),
        background,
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

/// Proximity used to merge vector primitives into one figure cluster.
const VECTOR_PAD: f64 = 24.0;
/// Minimum primitive count of a figure cluster.
const VECTOR_MIN_OBJECTS: usize = 5;
/// Minimum cluster width/height (PDF points) of a figure.
const VECTOR_MIN_WIDTH: f64 = 24.0;
const VECTOR_MIN_HEIGHT: f64 = 12.0;

fn center_inside(bbox: BBox, x: f64, y: f64) -> bool {
    x >= bbox[0] && x <= bbox[2] && y >= bbox[1] && y <= bbox[3]
}

fn char_inside_regions(ch: &PdfChar, regions: &[BBox]) -> bool {
    if regions.is_empty() {
        return false;
    }
    let cx = (ch.bbox[0] + ch.bbox[2]) / 2.0;
    let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
    regions.iter().any(|bbox| center_inside(*bbox, cx, cy))
}

fn parse_hex_rgb(value: &str) -> Option<[u8; 3]> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |start: usize| u8::from_str_radix(&hex[start..start + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn is_white_fill_rect(primitive: &GraphicPrimitive) -> bool {
    if !primitive.stroke_color.is_empty() {
        return false;
    }
    matches!(
        parse_hex_rgb(&primitive.fill_color),
        Some([r, g, b]) if r >= 0xF5 && g >= 0xF5 && b >= 0xF5
    )
}

fn graphic_kind_index(kind: GraphicKind) -> usize {
    match kind {
        GraphicKind::Rect => 0,
        GraphicKind::Line => 1,
        GraphicKind::Curve | GraphicKind::Polygon => 2,
    }
}

/// Cluster nearby vector primitives (lines, rects, curves) into figure
/// regions, skipping table frames, underlines, long rules, page backgrounds
/// and text-heavy form boxes. Mirrors the native engine's vector-graphics
/// heuristics: text whose centre falls inside a kept figure is chart/diagram
/// labelling and is rendered inside the figure bitmap instead of the text.
fn vector_graphic_regions(
    graphics: &[GraphicPrimitive],
    chars: &[PdfChar],
    table_boxes: &[BBox],
    image_bboxes: &[BBox],
    width: f64,
    height: f64,
) -> Vec<BBox> {
    if graphics.is_empty() || !(width > 0.0 && height > 0.0) {
        return Vec::new();
    }
    let mut shapes: Vec<(BBox, GraphicKind)> = Vec::new();
    for primitive in graphics {
        if !primitive.bbox.iter().all(|value| value.is_finite()) {
            continue;
        }
        let x0 = primitive.bbox[0].min(primitive.bbox[2]).max(0.0);
        let top = primitive.bbox[1].min(primitive.bbox[3]).max(0.0);
        let x1 = primitive.bbox[0].max(primitive.bbox[2]).min(width);
        let bottom = primitive.bbox[1].max(primitive.bbox[3]).min(height);
        if x1 < x0 || bottom < top {
            continue;
        }
        let box_w = x1 - x0;
        let box_h = bottom - top;
        if box_w <= 0.0 && box_h <= 0.0 {
            continue;
        }
        if primitive.kind == GraphicKind::Rect && box_w.min(box_h) <= 3.0 {
            continue;
        }
        if primitive.kind == GraphicKind::Rect && is_white_fill_rect(primitive) {
            continue;
        }
        if box_w >= 0.85 * width && box_h >= 0.85 * height {
            continue;
        }
        if (box_w >= 0.75 * width && box_h <= 3.0) || (box_h >= 0.75 * height && box_w <= 3.0) {
            continue;
        }
        let cx = (x0 + x1) / 2.0;
        let cy = (top + bottom) / 2.0;
        if table_boxes
            .iter()
            .any(|bbox| point_in_bbox(bbox, cx, cy, 2.0))
        {
            continue;
        }
        if image_bboxes
            .iter()
            .any(|bbox| point_in_bbox(bbox, cx, cy, 1.0))
        {
            continue;
        }
        shapes.push(([x0, top, x1, bottom], primitive.kind));
    }
    if shapes.len() < VECTOR_MIN_OBJECTS {
        return Vec::new();
    }

    let mut clusters: Vec<(BBox, usize, [usize; 3])> = Vec::new();
    for (bbox, kind) in shapes {
        let mut merged = bbox;
        let mut count = 1usize;
        let mut kinds = [0usize; 3];
        kinds[graphic_kind_index(kind)] = 1;
        let mut changed = true;
        while changed {
            changed = false;
            let mut remaining: Vec<(BBox, usize, [usize; 3])> = Vec::with_capacity(clusters.len());
            for (cluster_bbox, cluster_count, cluster_kinds) in clusters.drain(..) {
                let far = merged[2] + VECTOR_PAD < cluster_bbox[0]
                    || cluster_bbox[2] + VECTOR_PAD < merged[0]
                    || merged[3] + VECTOR_PAD < cluster_bbox[1]
                    || cluster_bbox[3] + VECTOR_PAD < merged[1];
                if far {
                    remaining.push((cluster_bbox, cluster_count, cluster_kinds));
                } else {
                    merged = [
                        merged[0].min(cluster_bbox[0]),
                        merged[1].min(cluster_bbox[1]),
                        merged[2].max(cluster_bbox[2]),
                        merged[3].max(cluster_bbox[3]),
                    ];
                    count += cluster_count;
                    for slot in 0..3 {
                        kinds[slot] += cluster_kinds[slot];
                    }
                    changed = true;
                }
            }
            clusters = remaining;
        }
        clusters.push((merged, count, kinds));
    }

    let mut regions = Vec::new();
    for (bbox, count, kinds) in clusters {
        let box_w = bbox[2] - bbox[0];
        let box_h = bbox[3] - bbox[1];
        if count < VECTOR_MIN_OBJECTS || box_w < VECTOR_MIN_WIDTH || box_h < VECTOR_MIN_HEIGHT {
            continue;
        }
        if box_w >= 0.9 * width && box_h >= 0.6 * height {
            continue;
        }
        if kinds[0] + kinds[2] == 0 {
            continue;
        }
        let text_chars = chars
            .iter()
            .filter(|ch| {
                let cx = (ch.bbox[0] + ch.bbox[2]) / 2.0;
                let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
                !ch.text.trim().is_empty() && center_inside(bbox, cx, cy)
            })
            .count();
        if text_chars >= 80 && kinds[0] + kinds[2] < 4 && count < 12 {
            continue;
        }
        let pad = 2.0;
        let region = [
            (bbox[0] - pad).max(0.0),
            (bbox[1] - pad).max(0.0),
            (bbox[2] + pad).min(width),
            (bbox[3] + pad).min(height),
        ];
        if region[2] - region[0] < 8.0 || region[3] - region[1] < 8.0 {
            continue;
        }
        regions.push(expand_chart_label_region(region, chars, width, height));
    }
    regions.sort_by(|a, b| a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0])));
    regions
}

/// Margin around a vector figure that can hold chart labels (category names,
/// value labels, axis ticks and legend entries) drawn as regular text rather
/// than vector paths.
const CHART_LABEL_MARGIN: f64 = 10.0;

fn is_numeric_label_word(word: &str) -> bool {
    let trimmed = word.trim_matches(|ch: char| {
        matches!(
            ch,
            '(' | ')' | '[' | ']' | ',' | ';' | '%' | '#' | '+' | '-' | '\u{2212}'
        )
    });
    if trimmed.is_empty() {
        return false;
    }
    let mut digits = 0usize;
    let mut other = 0usize;
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            digits += 1;
        } else if ch.is_alphabetic() {
            other += 1;
        }
    }
    digits > 0 && other <= 2
}

fn is_chart_label_line(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() || words.len() > 8 || text.chars().count() > 48 {
        return false;
    }
    if words.len() <= 3 {
        return true;
    }
    let numeric = words
        .iter()
        .filter(|word| is_numeric_label_word(word))
        .count();
    numeric * 2 >= words.len()
}

fn bbox_touches(region: BBox, bbox: BBox, margin: f64) -> bool {
    bbox[0] <= region[2] + margin
        && bbox[2] >= region[0] - margin
        && bbox[1] <= region[3] + margin
        && bbox[3] >= region[1] - margin
}

/// Grow a vector chart region so nearby short text labels are rendered into
/// the figure bitmap instead of becoming stray paragraphs in the flow.
///
/// Many vector bar charts keep bars/lines as paths but draw category names and
/// value labels as ordinary text. The shapes-only bounding box then cuts off
/// the labels (or leaves them as loose text next to the figure). Only compact
/// label-like lines touching the region are absorbed; prose lines and captions
/// are multi-word long lines and remain in the text flow.
fn expand_chart_label_region(region: BBox, chars: &[PdfChar], width: f64, height: f64) -> BBox {
    let base = region;
    let lines = lines_from_chars_in_page(chars, width, height);
    let mut expanded = region;
    for _ in 0..3 {
        let mut changed = false;
        for line in &lines {
            if !is_chart_label_line(&line.text)
                || !bbox_touches(expanded, line.bbox, CHART_LABEL_MARGIN)
            {
                continue;
            }
            let next = [
                expanded[0].min(line.bbox[0]).max(0.0),
                expanded[1].min(line.bbox[1]).max(0.0),
                expanded[2].max(line.bbox[2]).min(width),
                expanded[3].max(line.bbox[3]).min(height),
            ];
            if (next[0] - expanded[0]).abs() > 0.01
                || (next[1] - expanded[1]).abs() > 0.01
                || (next[2] - expanded[2]).abs() > 0.01
                || (next[3] - expanded[3]).abs() > 0.01
            {
                expanded = next;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Value labels and axis ticks occasionally sit so close to neighboring
    // ticks that line grouping merges several numbers into one long pseudo-
    // line. Absorb whole numeric tokens near the original shape box instead
    // of growing iteratively, so body text/captions cannot cascade in.
    let probe = [
        (base[0] - 6.0).max(0.0),
        (base[1] - 16.0).max(0.0),
        (base[2] + 6.0).min(width),
        (base[3] + 1.0).min(height),
    ];
    for token in numeric_label_tokens(chars) {
        if token[0] <= probe[2]
            && token[2] >= probe[0]
            && token[1] <= probe[3]
            && token[3] >= probe[1]
        {
            expanded[0] = expanded[0].min(token[0]).max(0.0);
            expanded[1] = expanded[1].min(token[1]).max(0.0);
            expanded[2] = expanded[2].max(token[2]).min(width);
            expanded[3] = expanded[3].max(token[3]).min(height);
        }
    }
    // Keep a hairline of white space so Word's picture crop never clips the
    // outermost antialiased glyph edge.
    [
        (expanded[0] - 1.5).max(0.0),
        (expanded[1] - 1.5).max(0.0),
        (expanded[2] + 1.5).min(width),
        (expanded[3] + 1.5).min(height),
    ]
}

fn numeric_label_tokens(chars: &[PdfChar]) -> Vec<BBox> {
    let mut glyphs: Vec<&PdfChar> = chars
        .iter()
        .filter(|ch| is_numeric_chart_glyph(ch) && ch.bbox.iter().all(|v| v.is_finite()))
        .collect();
    glyphs.sort_by(|a, b| {
        let ay = (a.bbox[1] + a.bbox[3]) / 2.0;
        let by = (b.bbox[1] + b.bbox[3]) / 2.0;
        ay.total_cmp(&by)
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });
    let mut tokens: Vec<(BBox, f64)> = Vec::new();
    for ch in glyphs {
        let size = ch.font_size.max(1.0);
        let center_y = (ch.bbox[1] + ch.bbox[3]) / 2.0;
        if let Some((bbox, row_y)) = tokens.last_mut() {
            let same_row = (center_y - *row_y).abs() <= 0.35 * size;
            let gap = ch.bbox[0] - bbox[2];
            if same_row && gap <= 1.1 * size && gap >= -0.5 * size {
                bbox[0] = bbox[0].min(ch.bbox[0]);
                bbox[1] = bbox[1].min(ch.bbox[1]);
                bbox[2] = bbox[2].max(ch.bbox[2]);
                bbox[3] = bbox[3].max(ch.bbox[3]);
                continue;
            }
        }
        tokens.push((ch.bbox, center_y));
    }
    tokens.into_iter().map(|(bbox, _)| bbox).collect()
}

fn is_numeric_chart_glyph(ch: &PdfChar) -> bool {
    if ch.rotated {
        return false;
    }
    let trimmed = ch.text.trim();
    !trimmed.is_empty()
        && trimmed.chars().all(|c| {
            c.is_ascii_digit()
                || matches!(
                    c,
                    ',' | '.' | '%' | '-' | '\u{2212}' | '+' | '(' | ')' | '/' | ':' | '\u{a0}'
                )
        })
}

/// Maximum dot-to-dot horizontal gap inside one formula cluster (points).
const FORMULA_HGAP: f64 = 12.0;
/// Maximum vertical gap between main line and superscript/subscript parts.
/// Loose glyph boxes already extend above/below the baseline, so a larger
/// window merges neighboring prose lines (gap ~1.5-2.5pt) into the formula.
const FORMULA_VGAP: f64 = 1.0;
/// Upper bounds protecting prose lines from becoming formula images.
const FORMULA_MAX_CHARS: usize = 64;
const FORMULA_MAX_WIDTH_RATIO: f64 = 0.65;
const FORMULA_MAX_HEIGHT_RATIO: f64 = 0.45;
/// Padding around a detected formula region (points).
const FORMULA_PAD: f64 = 2.0;

fn is_math_font_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("symbol")
        || lower.contains("math")
        || lower.contains("mtextra")
        || lower.contains("cambria math")
        || lower.contains("cambriamath")
        || lower.contains("cambria-math")
}

fn is_math_symbol_char(ch: char) -> bool {
    matches!(
        ch,
        '=' | '+'
            | '−'
            | '×'
            | '÷'
            | '±'
            | '≤'
            | '≥'
            | '≠'
            | '≈'
            | '∞'
            | '√'
            | '∫'
            | '∑'
            | '∏'
            | '∂'
            | '∆'
            | '∇'
            | '→'
            | '←'
            | '↔'
            | '∈'
            | '∝'
            | '≡'
            | '∼'
            | '′'
            | '″'
    ) || ('\u{0370}'..='\u{03FF}').contains(&ch)
        || ('\u{1D400}'..='\u{1D7FF}').contains(&ch)
}

fn char_math_text(ch: &PdfChar) -> Option<char> {
    let c = ch.text.trim().chars().next()?;
    Some(c)
}

fn is_formula_seed(ch: &PdfChar) -> bool {
    if ch.rotated {
        return false;
    }
    let Some(c) = char_math_text(ch) else {
        return false;
    };
    is_math_font_name(&ch.font_name) || is_math_symbol_char(c)
}

/// Ordinary upright text glyphs (body prose) are never part of a formula
/// cluster. Letting them join lets one seed swallow a whole prose line when a
/// denominator/radical touches its first word, after which the oversized
/// cluster is rejected and the formula falls back to broken text lines.
fn is_plain_upright_letter(ch: &PdfChar) -> bool {
    let Some(c) = char_math_text(ch) else {
        return false;
    };
    c.is_alphabetic() && !ch.italic && !is_math_font_name(&ch.font_name)
}

/// True for stacked inline structures (fractions, radicals, sub/superscripts
/// around a symbol) that linear Word text cannot reproduce on a baseline.
/// A single inline superscript (`y²`) stays ordinary editable text.
fn formula_is_stacked(members: &[usize], chars: &[PdfChar]) -> bool {
    let mut max_size = 0.0f64;
    let mut min_baseline = f64::INFINITY;
    let mut max_baseline = f64::NEG_INFINITY;
    let mut bbox = chars[members[0]].bbox;
    for &index in members {
        let ch = &chars[index];
        bbox = union_bbox(bbox, ch.bbox);
        if ch.font_size.is_finite() && ch.font_size > max_size {
            max_size = ch.font_size;
        }
        if ch.baseline.is_finite() && ch.baseline > 0.0 {
            min_baseline = min_baseline.min(ch.baseline);
            max_baseline = max_baseline.max(ch.baseline);
        }
    }
    if max_size <= 0.0 {
        return false;
    }
    let baseline_span = if max_baseline.is_finite() && min_baseline.is_finite() {
        max_baseline - min_baseline
    } else {
        0.0
    };
    baseline_span > 1.15 * max_size || (bbox[3] - bbox[1]) > 2.2 * max_size
}

fn char_available_for_formula(
    ch: &PdfChar,
    table_boxes: &[BBox],
    image_boxes: &[BBox],
    width: f64,
    height: f64,
) -> bool {
    if ch.rotated
        || ch.text.trim().is_empty()
        || !ch.bbox.iter().all(|value| value.is_finite())
        || ch.bbox[2] <= ch.bbox[0]
        || ch.bbox[3] <= ch.bbox[1]
        || ch.bbox[0] < -1.0
        || ch.bbox[1] < -1.0
        || ch.bbox[2] > width + 1.0
        || ch.bbox[3] > height + 1.0
    {
        return false;
    }
    let cx = (ch.bbox[0] + ch.bbox[2]) / 2.0;
    let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
    if table_boxes
        .iter()
        .any(|bbox| point_in_bbox(bbox, cx, cy, TABLE_BBOX_PAD))
    {
        return false;
    }
    !image_boxes
        .iter()
        .any(|bbox| point_in_bbox(bbox, cx, cy, 1.0))
}

fn char_math_styled(ch: &PdfChar) -> bool {
    ch.italic || is_math_font_name(&ch.font_name)
}

fn char_is_plain_punctuation(ch: &PdfChar) -> bool {
    let Some(c) = char_math_text(ch) else {
        return false;
    };
    !c.is_alphanumeric() && !ch.italic && !is_math_font_name(&ch.font_name)
}

fn char_is_digit(ch: &PdfChar) -> bool {
    char_math_text(ch).is_some_and(|c| c.is_ascii_digit())
}

fn formula_chars_close(a: &PdfChar, b: &PdfChar) -> bool {
    let max_size = a.font_size.max(b.font_size).max(1.0);
    let min_size = a.font_size.min(b.font_size).max(0.0);
    let hgap = (b.bbox[0] - a.bbox[2]).max(a.bbox[0] - b.bbox[2]).max(0.0);
    if hgap > FORMULA_HGAP {
        return false;
    }
    // Prose punctuation next to a formula (a sentence period/opening paren
    // after the closing token) is separated by a word space; formula
    // punctuation touches its neighboring glyphs.
    if (char_is_plain_punctuation(a) || char_is_plain_punctuation(b)) && hgap > 0.5 * max_size {
        return false;
    }
    let vgap = (b.bbox[1] - a.bbox[3]).max(a.bbox[1] - b.bbox[3]).max(0.0);
    let both_baselines = a.baseline > 0.0 && b.baseline > 0.0;
    let baseline_diff = if both_baselines {
        (a.baseline - b.baseline).abs()
    } else {
        0.0
    };
    if vgap <= FORMULA_VGAP {
        // Ordinary adjacent text lines overlap vertically through loose glyph
        // boxes; only allow a cross-baseline link for scripts, math-styled
        // stacked glyphs or aligned stacked digits.
        if baseline_diff <= 0.8 * max_size {
            return true;
        }
        if char_math_styled(a) && char_math_styled(b) {
            return true;
        }
        if (char_is_digit(a) && (char_math_styled(b) || char_is_digit(b)))
            || (char_is_digit(b) && char_math_styled(a))
        {
            return true;
        }
        if min_size < 0.8 * max_size && hgap <= 0.6 * max_size {
            return true;
        }
        let overlap = a.bbox[2].min(b.bbox[2]) - a.bbox[0].max(b.bbox[0]);
        if overlap <= 0.0 && hgap <= 0.2 * max_size && char_is_digit(a) && char_is_digit(b) {
            return true;
        }
        let wider = (a.bbox[2] - a.bbox[0]).max(b.bbox[2] - b.bbox[0]);
        return overlap > 0.0 && overlap >= 0.5 * wider;
    }
    // Fraction numerators/denominators and superscripts can have a loose-box
    // gap larger than VGAP while still belonging to the same formula; their
    // baselines stay within roughly one em. Prose lines below are farther
    // apart (about 1.5x the font size for 10-12pt text).
    both_baselines && baseline_diff <= 1.15 * max_size
}

fn merge_formula_regions(regions: &mut Vec<BBox>, page_width: f64) -> Vec<BBox> {
    regions.sort_by(|a, b| a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0])));
    let mut merged: Vec<BBox> = Vec::new();
    for region in regions.drain(..) {
        let mut current = region;
        let mut changed = true;
        while changed {
            changed = false;
            let mut remaining = Vec::with_capacity(merged.len());
            for existing in merged.drain(..) {
                let vertical_overlap = existing[3].min(current[3]) - existing[1].max(current[1]);
                let min_height = (existing[3] - existing[1])
                    .min(current[3] - current[1])
                    .max(0.0);
                let hgap = (current[0] - existing[2])
                    .max(existing[0] - current[2])
                    .max(0.0);
                let combined_w = existing[2].max(current[2]) - existing[0].min(current[0]);
                if min_height > 0.0
                    && vertical_overlap >= 0.5 * min_height
                    && hgap <= 28.0
                    && combined_w <= page_width * FORMULA_MAX_WIDTH_RATIO + 2.0 * FORMULA_PAD
                {
                    current = union_bbox(existing, current);
                    changed = true;
                } else {
                    remaining.push(existing);
                }
            }
            merged = remaining;
        }
        merged.push(current);
    }
    merged
}

fn formula_has_inline_neighbors(
    members: &[usize],
    candidate: usize,
    chars: &[PdfChar],
    bbox: BBox,
) -> bool {
    let ch = &chars[candidate];
    // Parentheses/digits of an equation number `(4.7)` are not prose; italic
    // math variables and math-font fragments are parts of the formula itself.
    if !ch.text.chars().any(char::is_alphabetic) || ch.italic || is_math_font_name(&ch.font_name) {
        return false;
    }
    let same_line =
        (ch.baseline - chars[members[0]].baseline).abs() <= 0.35 * ch.font_size.max(1.0);
    if !same_line {
        return false;
    }
    let hgap = (ch.bbox[0] - bbox[2]).max(bbox[0] - ch.bbox[2]).max(0.0);
    hgap <= 30.0
}

fn formula_is_prose_heavy(members: &[usize], chars: &[PdfChar]) -> bool {
    let max_size = members
        .iter()
        .filter_map(|&index| {
            let size = chars[index].font_size;
            (size.is_finite() && size > 0.0).then_some(size)
        })
        .fold(0.0f64, f64::max);
    let mut letters = 0usize;
    let mut prose_letters = 0usize;
    for &index in members {
        let ch = &chars[index];
        let Some(c) = char_math_text(ch) else {
            continue;
        };
        if !c.is_alphabetic() {
            continue;
        }
        letters += 1;
        let upright_plain = !ch.italic
            && !is_math_font_name(&ch.font_name)
            && !is_math_symbol_char(c)
            && ch.font_size >= 0.8 * max_size;
        if upright_plain {
            prose_letters += 1;
        }
    }
    prose_letters > 8 || (letters >= 4 && prose_letters as f64 / letters as f64 > 0.35)
}

fn formula_bbox(members: &[usize], chars: &[PdfChar], width: f64, height: f64) -> Option<BBox> {
    let mut bbox = chars[members[0]].bbox;
    let mut max_size = 0.0f64;
    let mut min_baseline = f64::INFINITY;
    let mut max_baseline = f64::NEG_INFINITY;
    let mut small_script = false;
    for &index in members {
        let ch = &chars[index];
        bbox = union_bbox(bbox, ch.bbox);
        if ch.font_size.is_finite() && ch.font_size > max_size {
            max_size = ch.font_size;
        }
        if ch.baseline.is_finite() && ch.baseline > 0.0 {
            min_baseline = min_baseline.min(ch.baseline);
            max_baseline = max_baseline.max(ch.baseline);
        }
    }
    if max_size <= 0.0 {
        return None;
    }
    for &index in members {
        let size = chars[index].font_size;
        if size.is_finite() && size > 0.0 && size < 0.8 * max_size {
            small_script = true;
            break;
        }
    }
    let width_pt = bbox[2] - bbox[0];
    let height_pt = bbox[3] - bbox[1];
    if width_pt > width * FORMULA_MAX_WIDTH_RATIO
        || height_pt > height * FORMULA_MAX_HEIGHT_RATIO
        || width_pt < 4.0
        || height_pt < 4.0
    {
        return None;
    }
    let multi_baseline = max_baseline.is_finite()
        && min_baseline.is_finite()
        && max_baseline - min_baseline > 0.4 * max_size;
    let tall = height_pt > 1.45 * max_size;
    if !(small_script || multi_baseline || tall) {
        return None;
    }
    Some([
        (bbox[0] - FORMULA_PAD).max(0.0),
        (bbox[1] - FORMULA_PAD).max(0.0),
        (bbox[2] + FORMULA_PAD).min(width),
        (bbox[3] + FORMULA_PAD).min(height),
    ])
}

fn union_bbox(a: BBox, b: BBox) -> BBox {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn bbox_overlap_ratio(a: BBox, b: BBox) -> f64 {
    let w = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let h = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let overlap = w * h;
    let area_a = ((a[2] - a[0]) * (a[3] - a[1])).max(0.0);
    let area_b = ((b[2] - b[0]) * (b[3] - b[1])).max(0.0);
    let min_area = area_a.min(area_b);
    if min_area > 0.0 {
        overlap / min_area
    } else {
        0.0
    }
}

/// Detect display-formula clusters in a digital page.
///
/// Formulas in Word-exported PDFs are a mix of Symbol fonts, Greek letters and
/// operators, italic variables, superscript/subscript glyphs and stacked
/// fraction lines. Grouping tight characters around math anchors and requiring
/// multi-baseline/tall shape or a smaller script size separates them from
/// ordinary prose and inline equations; the pipeline renders each region as an
/// exact image block and removes its characters from linear flow.
fn formula_regions(
    chars: &[PdfChar],
    table_boxes: &[BBox],
    image_boxes: &[BBox],
    width: f64,
    height: f64,
) -> Vec<BBox> {
    if chars.is_empty() || !(width > 0.0 && height > 0.0) {
        return Vec::new();
    }
    let eligible: Vec<usize> = chars
        .iter()
        .enumerate()
        .filter_map(|(index, ch)| {
            char_available_for_formula(ch, table_boxes, image_boxes, width, height).then_some(index)
        })
        .collect();
    if eligible.is_empty() {
        return Vec::new();
    }
    if !eligible.iter().any(|&index| is_formula_seed(&chars[index])) {
        return Vec::new();
    }

    // Cluster only math-like glyphs; ordinary upright letters act as barriers
    // so a denominator touching the first word of a prose line cannot pull the
    // whole line into the candidate cluster.
    let cluster_eligible: Vec<usize> = eligible
        .iter()
        .copied()
        .filter(|&index| !is_plain_upright_letter(&chars[index]))
        .collect();
    if cluster_eligible.is_empty() {
        return Vec::new();
    }

    let mut visited = vec![false; chars.len()];
    let mut regions: Vec<BBox> = Vec::new();
    for &start in &cluster_eligible {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![start];
        let mut members: Vec<usize> = Vec::new();
        let mut overflow = false;
        while let Some(index) = stack.pop() {
            members.push(index);
            if members.len() > FORMULA_MAX_CHARS {
                overflow = true;
                break;
            }
            for &candidate in &cluster_eligible {
                if visited[candidate] || !formula_chars_close(&chars[index], &chars[candidate]) {
                    continue;
                }
                visited[candidate] = true;
                stack.push(candidate);
            }
        }
        if members.is_empty()
            || !members.iter().any(|&index| is_formula_seed(&chars[index]))
            || !members.iter().any(|&index| char_math_styled(&chars[index]))
        {
            continue;
        }
        if overflow || members.len() < 2 || formula_is_prose_heavy(&members, chars) {
            continue;
        }
        let Some(region) = formula_bbox(&members, chars, width, height) else {
            continue;
        };
        // An inline formula inside a prose line has ordinary characters just
        // left/right on the same baseline. Simple inline superscripts stay
        // editable text (existing behavior); only stacked structures
        // (fractions, radicals, multi-baseline scripts) become an image region.
        let inline = eligible.iter().copied().any(|candidate| {
            !members.contains(&candidate)
                && formula_has_inline_neighbors(&members, candidate, chars, region)
        });
        let stacked = formula_is_stacked(&members, chars);
        if inline && !stacked {
            continue;
        }
        let region = extend_with_equation_number(region, &members, chars, &eligible, width, height);
        regions.push(region);
    }
    merge_formula_regions(&mut regions, width)
}

fn is_equation_number_char(ch: &PdfChar) -> bool {
    !ch.text.trim().is_empty()
        && ch
            .text
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '(' | ')' | '[' | ']' | '.'))
}

/// Include a right-aligned equation number such as `(4.3)` into the formula
/// region so it stays at the original position instead of becoming a stray
/// paragraph below the formula image. Finds the first parenthesized numeric
/// group to the right on the formula's vertical band; the gap can be wide on
/// pages where a centered narrow formula is far from the right margin.
fn extend_with_equation_number(
    region: BBox,
    members: &[usize],
    chars: &[PdfChar],
    eligible: &[usize],
    page_width: f64,
    page_height: f64,
) -> BBox {
    let mut candidates: Vec<&PdfChar> = eligible
        .iter()
        .filter_map(|&index| {
            if members.contains(&index) {
                return None;
            }
            let ch = &chars[index];
            if !is_equation_number_char(ch) {
                return None;
            }
            let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
            let in_band = (region[1] - 2.0..=region[3] + 2.0).contains(&cy);
            let right_of_formula = ch.bbox[0] >= region[2] - 2.0;
            (in_band && right_of_formula).then_some(ch)
        })
        .collect();
    if candidates.len() < 3 {
        return region;
    }
    candidates.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
    let mut groups: Vec<Vec<&PdfChar>> = Vec::new();
    for ch in candidates {
        match groups.last_mut() {
            Some(group) if ch.bbox[0] - group.last().unwrap().bbox[2] <= 8.0 => group.push(ch),
            _ => groups.push(vec![ch]),
        }
    }
    for group in groups {
        if group.len() < 3 {
            continue;
        }
        let text: String = group.iter().filter_map(|ch| char_math_text(ch)).collect();
        let is_equation_number = text.starts_with('(')
            && text.ends_with(')')
            && text.chars().any(|c| c.is_ascii_digit())
            && text
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '(' | ')' | '.'));
        if !is_equation_number {
            continue;
        }
        let mut extended = region;
        for ch in group {
            extended = union_bbox(extended, ch.bbox);
        }
        extended[0] = extended[0].max(0.0);
        extended[1] = extended[1].max(0.0);
        extended[2] = (extended[2] + 1.0).min(page_width);
        extended[3] = (extended[3] + 1.0).min(page_height);
        return extended;
    }
    region
}

/// Render figure regions, returning only successfully rendered boxes/blocks.
/// Failed regions are deliberately left out so their labels are not removed.
fn render_vector_figures<F>(regions: &[BBox], mut render: F) -> (Vec<BBox>, Vec<Block>)
where
    F: FnMut(BBox) -> Option<Block>,
{
    let mut rendered_regions = Vec::new();
    let mut rendered_blocks = Vec::new();
    for &region in regions {
        if let Some(block) = render(region) {
            rendered_regions.push(region);
            rendered_blocks.push(block);
        }
    }
    (rendered_regions, rendered_blocks)
}

/// Expanded box around a raster figure where stray vector labels still belong
/// to the figure (PDFs often draw axis/annotation labels just outside the
/// embedded image bitmap).
const FIGURE_LABEL_PAD: f64 = 24.0;

/// True when a vector "table" is really a diagram grid drawn inside figure
/// box(es): its centre lies in a box or most of its area is covered.
fn table_inside_boxes(table_bbox: BBox, boxes: &[BBox]) -> bool {
    if boxes.is_empty() {
        return false;
    }
    let [x0, top, x1, bottom] = table_bbox;
    if ![x0, top, x1, bottom].iter().all(|value| value.is_finite()) {
        return false;
    }
    let area = (x1 - x0).max(0.0) * (bottom - top).max(0.0);
    if area <= 0.0 {
        return false;
    }
    let cx = (x0 + x1) / 2.0;
    let cy = (top + bottom) / 2.0;
    if boxes.iter().any(|bbox| center_inside(*bbox, cx, cy)) {
        return true;
    }
    let mut overlap = 0.0;
    for bbox in boxes {
        let width = (x1.min(bbox[2]) - x0.max(bbox[0])).max(0.0);
        let height = (bottom.min(bbox[3]) - top.max(bbox[1])).max(0.0);
        overlap += width * height;
    }
    overlap >= 0.5 * area
}

/// Merge figure regions that sit side by side on nearly identical rows with a
/// narrow gap (a single diagram split into two clusters by its own vector
/// whitespace). Regions of different heights stay separate: the bounding
/// rectangle between them would cover body text beside the shorter figure.
fn merge_figure_regions(regions: &[BBox]) -> Vec<BBox> {
    const MAX_GAP: f64 = 40.0;
    const MIN_HEIGHT_OVERLAP: f64 = 0.85;
    let mut merged: Vec<BBox> = Vec::new();
    for &region in regions {
        let mut candidate = region;
        let mut changed = true;
        while changed {
            changed = false;
            let mut remaining = Vec::with_capacity(merged.len());
            for other in merged.drain(..) {
                let gap = if candidate[2] < other[0] {
                    other[0] - candidate[2]
                } else if other[2] < candidate[0] {
                    candidate[0] - other[2]
                } else {
                    0.0
                };
                let overlap_top = candidate[1].max(other[1]);
                let overlap_bottom = candidate[3].min(other[3]);
                let overlap = (overlap_bottom - overlap_top).max(0.0);
                let height = (candidate[3] - candidate[1])
                    .max(other[3] - other[1])
                    .max(1.0);
                if gap <= MAX_GAP && overlap >= MIN_HEIGHT_OVERLAP * height {
                    candidate = [
                        candidate[0].min(other[0]),
                        candidate[1].min(other[1]),
                        candidate[2].max(other[2]),
                        candidate[3].max(other[3]),
                    ];
                    changed = true;
                } else {
                    remaining.push(other);
                }
            }
            merged = remaining;
        }
        merged.push(candidate);
    }
    merged
}

/// Label padding scales with the figure size, capped at [`FIGURE_LABEL_PAD`]:
/// a small letterhead logo must not capture adjacent text blocks 24 pt away.
fn figure_label_pad(figure: &BBox) -> f64 {
    let width = (figure[2] - figure[0]).max(0.0);
    let height = (figure[3] - figure[1]).max(0.0);
    (0.15 * width.min(height)).min(FIGURE_LABEL_PAD)
}

fn bbox_intersection_area(a: BBox, b: BBox) -> f64 {
    let width = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let height = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    width * height
}

/// Captions sit right beside figures and start with a label word; everything
/// else inside the padded figure box is a chart/diagram label.
fn starts_like_caption(text: &str) -> bool {
    let lower = text.trim_start().to_lowercase();
    [
        "figure",
        "fig.",
        "fig ",
        "table",
        "таблица",
        "рисунок",
        "рис.",
        "рис ",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

fn keep_block_outside_figures(block: &Block, figure_boxes: &[BBox]) -> bool {
    if figure_boxes.is_empty() || matches!(block.kind, BlockKind::Table | BlockKind::Image) {
        return true;
    }
    let [x0, top, x1, bottom] = block.bbox;
    if ![x0, top, x1, bottom].iter().all(|value| value.is_finite()) {
        return true;
    }
    let cx = (x0 + x1) / 2.0;
    let cy = (top + bottom) / 2.0;
    let block_area = (x1 - x0).max(0.0) * (bottom - top).max(0.0);
    let near_figure = figure_boxes.iter().any(|figure| {
        let pad = figure_label_pad(figure);
        let label_box = [
            figure[0] - pad,
            figure[1] - pad,
            figure[2] + pad,
            figure[3] + pad,
        ];
        if cx < label_box[0] || cx > label_box[2] || cy < label_box[1] || cy > label_box[3] {
            return false;
        }
        // A block merely centred near a figure (for example a letterhead line
        // next to a logo) is kept; a chart label is mostly inside the padded
        // figure box.
        block_area > 0.0
            && bbox_intersection_area([x0, top, x1, bottom], label_box) >= 0.5 * block_area
    });
    !near_figure || starts_like_caption(&block.text)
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
            baseline: 0.0,
            font_name: String::new(),
            font_size: 1.0,
            bold: false,
            italic: false,
            underline: false,
            color: String::new(),
            rotated: false,
            rotation: 0.0,
        };
        let chars = vec![ch("A"), ch(" "), ch("\r"), ch("\n"), ch("б"), ch("")];
        assert_eq!(non_ws_chars(&chars), 2);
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

    #[test]
    fn page_routing_detects_scans_but_keeps_sparse_digital_pages() {
        let page_area = 595.28 * 841.89;
        let partial = [[70.0, 120.0, 520.0, 720.0]];
        let full_page = [[0.0, 0.0, 595.28, 841.89]];
        // No raster content: blank/short/vector pages stay digital.
        assert!(!page_looks_like_scan(0, &[], page_area, false));
        assert!(!page_looks_like_scan(1, &[], page_area, false));
        // A partial raster is a scan in an all-scan/single-page document, but
        // a figure page inside a mostly-digital report.
        assert!(page_looks_like_scan(0, &partial, page_area, false));
        assert!(!page_looks_like_scan(0, &partial, page_area, true));
        // 16+ digital characters (captions/covers/signatures) stay digital.
        assert!(!page_looks_like_scan(20, &partial, page_area, false));
        assert!(!page_looks_like_scan(20, &full_page, page_area, true));
        // A full-page raster scan is OCR even inside a mostly-digital doc.
        assert!(page_looks_like_scan(0, &full_page, page_area, false));
        assert!(page_looks_like_scan(0, &full_page, page_area, true));
    }

    #[test]
    fn merge_figure_regions_only_joins_equal_height_split_diagrams() {
        // BERT Figure 1: two clusters of the same diagram with a 35 pt gap.
        let split = [[74.9, 64.9, 260.5, 244.4], [295.1, 62.2, 523.1, 244.4]];
        let merged = merge_figure_regions(&split);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0], [74.9, 62.2, 523.1, 244.4]);

        // Two figures of different heights must not be merged: the bounding
        // rectangle would cover body text beside the shorter figure.
        let different = [[50.0, 50.0, 150.0, 120.0], [170.0, 50.0, 270.0, 320.0]];
        let separate = merge_figure_regions(&different);
        assert_eq!(separate.len(), 2);
        assert_eq!(separate[0], different[0]);
        assert_eq!(separate[1], different[1]);
    }

    #[test]
    fn figure_label_filter_scales_pad_and_protects_letterhead_and_russian_caption() {
        let make_block = |bbox: BBox, text: &str| {
            let mut block = Block::new(BlockKind::Paragraph, bbox);
            block.text = text.to_string();
            block
        };
        // Small letterhead logo: 15% of 40pt = 6pt pad; adjacent short text
        // just to the right stays (the old fixed 24pt pad dropped it).
        let logo = [[50.0, 50.0, 90.0, 90.0]];
        assert!((figure_label_pad(&logo[0]) - 6.0).abs() < 1e-9);
        let adjacent = make_block([92.0, 55.0, 104.0, 68.0], "Acme");
        assert!(keep_block_outside_figures(&adjacent, &logo));

        // Large figure: a chart label mostly inside the padded figure box is
        // dropped, while a Russian caption and a body line stay.
        let figure = [[50.0, 100.0, 300.0, 500.0]];
        assert!((figure_label_pad(&figure[0]) - FIGURE_LABEL_PAD).abs() < 1e-9);
        let label = make_block([60.0, 110.0, 100.0, 120.0], "output size: 224");
        assert!(!keep_block_outside_figures(&label, &figure));
        let caption = make_block([40.0, 510.0, 220.0, 525.0], "Рисунок 1. Схема");
        assert!(starts_like_caption("Рисунок 1. Схема"));
        assert!(keep_block_outside_figures(&caption, &figure));
        assert!(starts_like_caption("Figure 3. Example"));
        let body = make_block([310.0, 110.0, 500.0, 140.0], "body text");
        assert!(keep_block_outside_figures(&body, &figure));
    }

    fn fchar(text: &str, bbox: BBox, font_size: f64, font_name: &str, italic: bool) -> PdfChar {
        PdfChar {
            text: text.to_string(),
            bbox,
            baseline: bbox[3] - font_size * 0.2,
            font_name: font_name.to_string(),
            font_size,
            bold: false,
            italic,
            underline: false,
            color: "#000000".to_string(),
            rotated: false,
            rotation: 0.0,
        }
    }

    #[test]
    fn formula_regions_detects_display_formula_with_math_fonts() {
        let chars = vec![
            fchar(
                "Y",
                [242.0, 70.0, 251.0, 82.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar("=", [253.0, 70.0, 263.0, 82.0], 12.0, "SymbolMT", false),
            fchar(
                "C",
                [262.0, 70.0, 270.0, 82.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "y",
                [269.0, 75.0, 275.0, 82.0],
                7.0,
                "Times New Roman",
                true,
            ),
            fchar("ρ", [277.0, 70.0, 284.0, 82.0], 12.0, "SymbolMT", false),
            fchar("υ", [284.0, 70.0, 291.0, 82.0], 12.0, "SymbolMT", false),
            fchar(
                "2",
                [291.0, 61.0, 297.0, 70.0],
                7.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "2",
                [291.0, 81.0, 297.0, 92.0],
                12.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "S",
                [301.0, 70.0, 310.0, 82.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "(",
                [349.0, 82.0, 352.4, 92.5],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "4",
                [352.4, 82.0, 357.4, 92.5],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                ".",
                [357.5, 82.0, 360.0, 92.5],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "3",
                [360.0, 82.0, 365.0, 92.5],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                ")",
                [365.0, 82.0, 368.3, 92.5],
                10.0,
                "Times New Roman",
                false,
            ),
            // Neighboring prose line must stay outside the formula region.
            fchar(
                "с",
                [106.9, 97.0, 112.0, 110.0],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "л",
                [112.0, 97.0, 116.5, 110.0],
                10.0,
                "Times New Roman",
                false,
            ),
        ];
        let regions = formula_regions(&chars, &[], &[], 595.0, 842.0);
        assert_eq!(regions.len(), 1, "regions: {regions:?}");
        let region = regions[0];
        assert!(region[0] <= 242.5 && region[2] >= 369.0, "{region:?}");
        assert!(region[1] <= 61.5 && region[3] >= 92.5, "{region:?}");
        assert!(
            !center_inside(region, 109.0, 103.0),
            "prose swallowed: {region:?}"
        );
    }

    #[test]
    fn formula_regions_cambria_math_only_and_far_equation_number() {
        assert!(!is_math_font_name("Cambria"));
        assert!(!is_math_font_name("CambriaPSMT"));
        assert!(is_math_font_name("Cambria Math"));
        assert!(is_math_font_name("CambriaMath"));
        let chars = vec![
            fchar(
                "Y",
                [100.0, 100.0, 110.0, 112.0],
                12.0,
                "Cambria Math",
                true,
            ),
            fchar("=", [112.0, 100.0, 122.0, 112.0], 12.0, "SymbolMT", false),
            fchar("x", [123.0, 100.0, 130.0, 112.0], 12.0, "Cambria", true),
            fchar("2", [131.0, 92.0, 136.0, 102.0], 7.0, "Cambria", false),
            // Right-aligned equation number far from a narrow centered formula.
            fchar("(", [520.0, 102.0, 523.0, 114.0], 10.0, "Cambria", false),
            fchar("4", [523.0, 102.0, 528.0, 114.0], 10.0, "Cambria", false),
            fchar(".", [528.0, 102.0, 531.0, 114.0], 10.0, "Cambria", false),
            fchar("9", [531.0, 102.0, 536.0, 114.0], 10.0, "Cambria", false),
            fchar(")", [536.0, 102.0, 539.0, 114.0], 10.0, "Cambria", false),
        ];
        let regions = formula_regions(&chars, &[], &[], 595.0, 842.0);
        assert_eq!(regions.len(), 1, "regions={regions:?}");
        assert!(
            regions[0][2] >= 539.5,
            "number not attached: {:?}",
            regions[0]
        );
    }

    #[test]
    fn formula_regions_attaches_equation_number_page() {
        // Existing formula test covers a near number; this ensures the same
        // path works for a right-aligned number after the wide-gap rewrite.
        let chars = vec![
            fchar("=", [100.0, 100.0, 110.0, 112.0], 12.0, "SymbolMT", false),
            fchar(
                "G",
                [111.0, 100.0, 120.0, 112.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "(",
                [520.0, 102.0, 523.0, 114.0],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "1",
                [523.0, 102.0, 528.0, 114.0],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                ")",
                [528.0, 102.0, 531.0, 114.0],
                10.0,
                "Times New Roman",
                false,
            ),
        ];
        // No small script / multi-baseline / tall evidence: not a formula.
        assert!(formula_regions(&chars, &[], &[], 595.0, 842.0).is_empty());
    }

    #[test]
    fn formula_regions_ignores_inline_formula_inside_prose_sentence() {
        // "where x = y² is 2." — a short sentence with an inline equation and
        // superscript must stay editable prose, not be absorbed into an image.
        let mut chars = Vec::new();
        let mut x = 70.0;
        for c in "where".chars() {
            chars.push(fchar(
                &c.to_string(),
                [x, 100.0, x + 5.5, 112.0],
                10.0,
                "Times New Roman",
                false,
            ));
            x += 5.8;
        }
        x += 6.0;
        chars.push(fchar(
            "x",
            [x, 100.0, x + 6.0, 112.0],
            10.0,
            "Times New Roman",
            true,
        ));
        x += 7.0;
        chars.push(fchar(
            "=",
            [x, 100.0, x + 9.0, 112.0],
            10.0,
            "SymbolMT",
            false,
        ));
        x += 10.0;
        chars.push(fchar(
            "y",
            [x, 100.0, x + 6.0, 112.0],
            10.0,
            "Times New Roman",
            true,
        ));
        chars.push(fchar(
            "2",
            [x + 7.0, 93.0, x + 12.0, 102.0],
            7.0,
            "Times New Roman",
            false,
        ));
        x += 15.0;
        for c in "is".chars() {
            chars.push(fchar(
                &c.to_string(),
                [x, 100.0, x + 5.5, 112.0],
                10.0,
                "Times New Roman",
                false,
            ));
            x += 5.8;
        }
        x += 4.0;
        chars.push(fchar(
            "2",
            [x, 100.0, x + 5.5, 112.0],
            10.0,
            "Times New Roman",
            false,
        ));
        x += 6.0;
        chars.push(fchar(
            ".",
            [x, 100.0, x + 3.0, 112.0],
            10.0,
            "Times New Roman",
            false,
        ));
        assert!(formula_regions(&chars, &[], &[], 595.0, 842.0).is_empty());
    }

    #[test]
    fn formula_regions_ignores_plain_prose_and_inline_equation() {
        let prose: Vec<PdfChar> = "Hello world without any formulas"
            .chars()
            .enumerate()
            .map(|(i, c)| {
                fchar(
                    &c.to_string(),
                    [70.0 + i as f64 * 6.0, 100.0, 75.0 + i as f64 * 6.0, 112.0],
                    10.0,
                    "Times New Roman",
                    false,
                )
            })
            .collect();
        assert!(formula_regions(&prose, &[], &[], 595.0, 842.0).is_empty());

        // A short single-baseline equality is not enough without script/tall evidence.
        let inline = vec![
            fchar(
                "Y",
                [200.0, 100.0, 208.0, 112.0],
                10.0,
                "Times New Roman",
                true,
            ),
            fchar("=", [209.0, 100.0, 218.0, 112.0], 10.0, "SymbolMT", false),
            fchar(
                "G",
                [219.0, 100.0, 228.0, 112.0],
                10.0,
                "Times New Roman",
                true,
            ),
        ];
        assert!(formula_regions(&inline, &[], &[], 595.0, 842.0).is_empty());

        // Inline equation inside a long sentence is too wide and must stay text.
        let mut sentence = prose.clone();
        sentence.extend(inline.iter().cloned());
        assert!(formula_regions(&sentence, &[], &[], 595.0, 842.0).is_empty());
    }

    #[test]
    fn formula_regions_respects_tables_and_page_bounds() {
        let chars = vec![
            fchar("=", [300.0, 50.0, 310.0, 62.0], 12.0, "SymbolMT", false),
            fchar("ρ", [311.0, 50.0, 318.0, 62.0], 12.0, "SymbolMT", false),
            fchar(
                "2",
                [311.0, 42.0, 317.0, 51.0],
                7.0,
                "Times New Roman",
                false,
            ),
        ];
        let tables = [[250.0, 30.0, 450.0, 90.0]];
        assert!(formula_regions(&chars, &tables, &[], 595.0, 842.0).is_empty());

        let outside = vec![fchar(
            "=",
            [700.0, 50.0, 710.0, 62.0],
            12.0,
            "SymbolMT",
            false,
        )];
        assert!(formula_regions(&outside, &[], &[], 595.0, 842.0).is_empty());
    }

    #[test]
    fn formula_regions_detects_stacked_inline_fractions_without_prose_leak() {
        // Inline ratios `dNп/dV > dNп/dV` inside a prose line: the upright
        // body-size words to the right must not be absorbed (that used to make
        // the cluster overflow and leave numerators/denominators as stray
        // text lines). The fraction itself is a stacked formula and belongs
        // in one image region.
        let mut chars = vec![
            fchar(
                "d",
                [73.8, 735.1, 79.8, 747.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "N",
                [79.8, 735.1, 87.8, 747.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "n",
                [88.7, 741.5, 92.2, 748.5],
                7.0,
                "Times New Roman",
                true,
            ),
            fchar(">", [97.4, 741.7, 104.0, 753.6], 12.0, "SymbolMT", false),
            fchar(
                "d",
                [107.7, 735.1, 113.7, 747.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "N",
                [113.7, 735.1, 121.7, 747.0],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "n",
                [122.7, 741.5, 126.2, 748.5],
                7.0,
                "Times New Roman",
                true,
            ),
            fchar(
                ".",
                [129.3, 742.8, 132.3, 754.7],
                11.9,
                "Times New Roman",
                false,
            ),
            fchar(
                "d",
                [76.3, 752.0, 82.3, 763.9],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "V",
                [82.3, 752.0, 89.6, 763.9],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "d",
                [110.2, 752.0, 116.2, 763.9],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                "V",
                [116.2, 752.0, 123.5, 763.9],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar(
                ".",
                [133.9, 754.4, 136.4, 764.3],
                10.0,
                "Times New Roman",
                false,
            ),
        ];
        // Prose line starting right after the second ratio.
        let prose = "Интервал вторых режимов";
        let mut x = 139.0;
        for ch in prose.chars() {
            chars.push(fchar(
                &ch.to_string(),
                [x, 754.4, x + 5.0, 764.3],
                10.0,
                "Times New Roman",
                false,
            ));
            x += 5.5;
        }
        let regions = formula_regions(&chars, &[], &[], 595.0, 842.0);
        assert_eq!(regions.len(), 1, "regions: {regions:?}");
        let region = regions[0];
        assert!(region[0] <= 74.5, "{region:?}");
        assert!(region[2] >= 130.0 && region[2] <= 140.0, "{region:?}");
        // Upright prose glyphs to the right stay outside the formula image.
        assert!(!center_inside(region, 145.0, 759.3), "{region:?}");
    }

    #[test]
    fn formula_regions_merges_leading_assignment_v_equals() {
        // Display formula `V = sqrt(...)`: the assignment `V =` sits 11.4pt
        // left of the radical glyphs; it must join the same image region
        // instead of being emitted as a stray heading below the formula.
        let chars = vec![
            fchar(
                "V",
                [205.0, 581.0, 212.3, 596.9],
                12.0,
                "Times New Roman",
                true,
            ),
            fchar("=", [216.7, 581.4, 223.3, 596.8], 12.0, "SymbolMT", false),
            fchar("ρ", [234.7, 581.0, 242.7, 596.9], 12.0, "SymbolMT", false),
            fchar(
                "0",
                [240.9, 593.0, 246.9, 602.0],
                7.0,
                "Times New Roman",
                false,
            ),
        ];
        let regions = formula_regions(&chars, &[], &[], 595.0, 842.0);
        assert_eq!(regions.len(), 1, "regions: {regions:?}");
        let region = regions[0];
        assert!(region[0] <= 203.5, "assignment not included: {region:?}");
        assert!(region[2] >= 248.5, "{region:?}");
    }

    #[test]
    fn formula_regions_ignores_plain_prose_equality_with_punctuation() {
        // `тяги (РП=Рр).` in ordinary upright body font: punctuation around an
        // equals sign on two adjacent lines must not form a formula image.
        let chars = vec![
            fchar(
                ",",
                [496.5, 100.0, 499.0, 112.0],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "(",
                [502.9, 113.0, 506.3, 125.0],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                "=",
                [516.6, 113.0, 522.2, 125.0],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                ")",
                [532.8, 113.0, 536.1, 125.0],
                10.0,
                "Times New Roman",
                false,
            ),
            fchar(
                ".",
                [536.2, 113.0, 538.6, 125.0],
                10.0,
                "Times New Roman",
                false,
            ),
        ];
        assert!(formula_regions(&chars, &[], &[], 595.0, 842.0).is_empty());
    }

    #[test]
    fn furniture_only_ocr_page_falls_back_to_full_page_image() {
        let page_number = TextLine {
            text: "12".to_string(),
            bbox: [280.0, 800.0, 310.0, 814.0],
            font_size: 10.0,
            font_name: "Arial".to_string(),
            ..TextLine::default()
        };
        let (cleaned, furniture) = separate_furniture(vec![vec![page_number]], &[842.0]);
        assert!(cleaned[0].is_empty());
        assert_eq!(furniture[0].len(), 1);
        let ocr = OcrPage {
            width: 595.0,
            height: 842.0,
            lines: Vec::new(),
            tables: Vec::new(),
            image_blocks: Vec::new(),
            background: None,
        };
        let mut fallback = Block::new(BlockKind::Image, [0.0, 0.0, 595.0, 842.0]);
        fallback.image = Some(ImageAsset {
            data: vec![1, 2, 3],
            ext: "png".to_string(),
            width: 1,
            height: 1,
        });
        let page = finish_ocr_page(2, ocr, cleaned[0].clone(), furniture[0].clone(), || {
            Ok(fallback)
        })
        .unwrap();
        assert_eq!(page.number, 3);
        assert_eq!(page.blocks.len(), 1);
        assert_eq!(page.blocks[0].kind, BlockKind::Image);
        assert_eq!(page.blocks[0].bbox, [0.0, 0.0, 595.0, 842.0]);
        assert!(page.blocks[0].image.is_some());
        assert!(page.background.is_none());
        assert_eq!(page.furniture.len(), 1);
        assert_eq!(page.furniture[0].text, "12");
    }

    #[test]
    fn ocr_page_with_body_text_does_not_use_image_fallback() {
        let line = TextLine {
            text: "Body text".to_string(),
            bbox: [50.0, 100.0, 200.0, 114.0],
            font_size: 10.0,
            font_name: "Arial".to_string(),
            ..TextLine::default()
        };
        let ocr = OcrPage {
            width: 595.0,
            height: 842.0,
            lines: Vec::new(),
            tables: Vec::new(),
            image_blocks: Vec::new(),
            background: None,
        };
        let page = finish_ocr_page(
            0,
            ocr,
            vec![line],
            Vec::new(),
            || -> Result<Block, EngineError> {
                panic!("fallback must not render when OCR text remains")
            },
        )
        .unwrap();
        assert_eq!(page.blocks.len(), 1);
        assert!(page.blocks[0].text.contains("Body text"));
        assert!(page
            .blocks
            .iter()
            .all(|block| block.kind != BlockKind::Image));
    }

    #[test]
    fn ocr_page_with_existing_image_fallback_is_not_rerendered() {
        let mut existing = Block::new(BlockKind::Image, [0.0, 0.0, 595.0, 842.0]);
        existing.image = Some(ImageAsset {
            data: vec![9],
            ext: "png".to_string(),
            width: 1,
            height: 1,
        });
        let ocr = OcrPage {
            width: 595.0,
            height: 842.0,
            lines: Vec::new(),
            tables: Vec::new(),
            image_blocks: vec![existing],
            background: None,
        };
        let page = finish_ocr_page(
            0,
            ocr,
            Vec::new(),
            Vec::new(),
            || -> Result<Block, EngineError> {
                panic!("an existing page-image fallback must not be rendered twice")
            },
        )
        .unwrap();
        assert_eq!(page.blocks.len(), 1);
        assert_eq!(page.blocks[0].kind, BlockKind::Image);
    }

    #[test]
    fn failed_vector_figure_render_is_not_added_to_figure_boxes() {
        let regions = [[50.0, 50.0, 150.0, 150.0], [200.0, 50.0, 300.0, 150.0]];
        let (rendered_regions, rendered_blocks) = render_vector_figures(&regions, |region| {
            (region[0] > 100.0).then(|| Block::new(BlockKind::Image, region))
        });
        assert_eq!(rendered_regions, vec![regions[1]]);
        assert_eq!(rendered_blocks.len(), 1);
        assert!(!rendered_regions.contains(&regions[0]));
    }
}
