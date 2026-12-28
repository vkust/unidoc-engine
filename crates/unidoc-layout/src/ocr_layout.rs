//! OCR line layout: pixel-space OCR line boxes → styled logical blocks.
//!
//! Ports the style heuristics of PdfToAll's `ocr_layout.py::_style_stats`
//! (3×3 erosion ratio for bold, shear projection for italic) and adds ink
//! colour estimation. Geometry is mapped from OCR image pixels into page
//! points with [`RectMap`]; logical grouping and reading order are then
//! delegated to [`crate::blocks::classify_lines`] and
//! [`crate::columns::reading_order`], so OCR blocks follow the same heading,
//! paragraph and list rules as digital pages and never set `ocr_line`.

use image::RgbImage;
use unidoc_model::{normalize_ocr_line_text, BBox, Block, TextLine, TextRun};

use crate::blocks::{
    body_size, classify_lines, looks_like_heading_text, match_list_marker, HEADING_RATIO,
};
use crate::columns::reading_order;

/// Font name reported for OCR lines (the rendered font is unknown).
const FONT_NAME: &str = "Arial";
/// Two OCR boxes belong to the same visual line when their vertical overlap
/// is at least this share of the smaller box height. Detector boxes of the
/// same line jitter vertically by a few pixels, while consecutive text lines
/// overlap by far less than half a line height.
const MERGE_VERTICAL_OVERLAP: f64 = 0.5;
/// Maximum horizontal gap between two boxes of one visual line, relative to
/// the smaller box height, for merging them into a single line. Adjacent
/// fragments of one line are separated by a space or punctuation, while
/// table columns and page columns leave a wider gutter.
const MERGE_GAP_RATIO: f64 = 0.8;
/// Relative tolerance around the page body size within which estimated OCR
/// line sizes are snapped to the body size. Detection box heights (and thus
/// height-derived size estimates) of same-font lines vary by up to ~40% on
/// short/low-glyph lines (e.g. "актов»;");
/// without snapping, paragraph grouping splits at random lines and reading
/// order puts the orphaned line after the whole paragraph. Heading candidates
/// (bold, list/heading markers, text context or size above
/// [`HEADING_RATIO`]) are never snapped: a 12 pt heading on a 10 pt page sits
/// inside this band and would otherwise be demoted to body text.
const BODY_SIZE_SNAP_TOLERANCE: f64 = 0.40;

/// Luma below which a pixel counts as dark ink (same threshold as
/// `ocr_layout.py::_style_stats`).
const INK_LUMA: f64 = 165.0;
/// Bright saturated pixels (for example yellow) are ink even above
/// [`INK_LUMA`], as long as they stay below this luma.
const COLOR_INK_LUMA: f64 = 235.0;
/// Minimum channel spread for a bright pixel to count as coloured ink.
const COLOR_CHROMA: f64 = 60.0;
/// Median luma of the crop border below which the crop is a dark filled
/// background with light ink (for example a white-on-dark table header).
const DARK_BACKGROUND_LUMA: f64 = 96.0;
/// Luma difference above the crop background required for light ink on a
/// dark fill. Mirrors the 90-unit contrast of [`INK_LUMA`] on white paper.
const LIGHT_INK_CONTRAST: f64 = 90.0;
/// Tolerance used when snapping an OCR line angle to a table rotation.
const ROTATION_SNAP_TOLERANCE: f64 = 25.0;
/// Minimum vertical gap, relative to the larger adjacent line size, that a
/// heading candidate must keep from every line in its column before its
/// measured font size is preserved. Lines inside a paragraph sit closer
/// (or even overlap after skew/bbox noise); snapping their noisy sizes keeps
/// paragraph grouping stable.
const HEADING_ISOLATION_GAP: f64 = 0.10;
/// Ink pixels needed before the crop is treated as containing glyphs.
const MIN_INK_AREA: usize = 20;
/// Default 3×3 erosion ratio above which strokes are bold when no page
/// baseline is available (direct [`estimate_line_style`] calls).
const BOLD_THRESHOLD: f64 = 0.27;
/// Minimum ink area for a reliable erosion ratio.
const BOLD_MIN_AREA: usize = 100;
/// Absolute shear fit above which glyph strokes lean enough for italic.
const ITALIC_THRESHOLD: f64 = 0.09;
/// Minimum ink area / crop size for a reliable shear fit.
const ITALIC_MIN_AREA: usize = 150;
const ITALIC_MIN_WIDTH: usize = 12;
const ITALIC_MIN_HEIGHT: usize = 8;
/// Padding added around the pixel bbox before cropping, as in `_style_stats`.
const CROP_PAD: i64 = 2;
/// Channel spread at or below which the ink colour is reported as `#000000`.
const GRAY_CHROMA: i32 = 24;
/// Fills with luma at or below this limit are treated as dark headers: a
/// caller that knows the cell fill seeds light-on-dark style estimation even
/// when the automatic dark-background threshold ([`DARK_BACKGROUND_LUMA`]) is
/// not reached (for example `#4472C4` or `#64748B`). The limit also matches
/// the borderless fill evidence threshold in `ocr_tables`.
pub(crate) const FILL_POLARITY_MAX_LUMA: f64 = 160.0;

/// One OCR text line in pixel coordinates of the OCR input image.
#[derive(Debug, Clone)]
pub struct OcrLineInput {
    pub text: String,
    pub bbox: BBox,
    pub quad: [[f64; 2]; 4],
    pub angle: f32,
    pub confidence: f32,
}

/// Affine pixel → page-points mapping (`page = [ox + x*sx, oy + y*sy]`).
#[derive(Debug, Clone, Copy)]
pub struct RectMap {
    pub sx: f64,
    pub sy: f64,
    pub ox: f64,
    pub oy: f64,
}

impl RectMap {
    /// Map a pixel-space bbox into page points.
    pub fn map_bbox(&self, px: BBox) -> BBox {
        [
            self.ox + px[0] * self.sx,
            self.oy + px[1] * self.sy,
            self.ox + px[2] * self.sx,
            self.oy + px[3] * self.sy,
        ]
    }

    /// Inverse of [`Self::map_bbox`]: page points back to pixels.
    pub fn to_pixel_bbox(&self, page: BBox) -> BBox {
        let inverse = |value: f64, scale: f64, offset: f64| {
            if scale.abs() > f64::EPSILON {
                (value - offset) / scale
            } else {
                0.0
            }
        };
        [
            inverse(page[0], self.sx, self.ox),
            inverse(page[1], self.sy, self.oy),
            inverse(page[2], self.sx, self.ox),
            inverse(page[3], self.sy, self.oy),
        ]
    }
}

/// Inputs shared by every OCR line of one page.
pub struct OcrLayoutContext<'a> {
    pub image: &'a image::RgbImage,
    pub page_width: f64,
    pub page_height: f64,
    pub map: RectMap,
}

/// Estimated visual style of one OCR line.
#[derive(Debug, Clone, PartialEq)]
pub struct LineStyle {
    pub bold: bool,
    pub italic: bool,
    pub color: String,
    pub font_size: f64,
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// DBNet unclipping expands each detected line box well beyond the glyph
/// height (roughly 4/3 of the font size on typical scans). Calibration on
/// real scans (Arial word widths against source PDFs) puts the font em at
/// ~0.65 of the detector box height; `height / 0.9` overestimated by ~1.7x,
/// which made flow DOCX wrap/overlap lines via aggressive negative tracking.
const OCR_BOX_TO_FONT_SIZE: f64 = 0.65;

fn estimate_font_size(pixel_bbox: BBox, map: &RectMap) -> f64 {
    let height = pixel_bbox[3] - pixel_bbox[1];
    if !height.is_finite() || height <= 0.0 || !map.sy.is_finite() || map.sy <= 0.0 {
        return 0.0;
    }
    round1(height * map.sy * OCR_BOX_TO_FONT_SIZE)
}

fn pixel_luma(pixel: &image::Rgb<u8>) -> f64 {
    0.299 * f64::from(pixel[0]) + 0.587 * f64::from(pixel[1]) + 0.114 * f64::from(pixel[2])
}

/// Mask predicate for erosion/shear: the luma threshold of
/// `ocr_layout.py::_style_stats`, so light coloured anti-aliased edges do not
/// dilute bold measurement.
fn is_dark_ink(pixel: &image::Rgb<u8>) -> bool {
    pixel_luma(pixel) < INK_LUMA
}

/// Ink predicate for colour extraction: dark pixels plus saturated brighter
/// colour (for example yellow text).
fn is_colored_ink(pixel: &image::Rgb<u8>) -> bool {
    if is_dark_ink(pixel) {
        return true;
    }
    let max = pixel[0].max(pixel[1]).max(pixel[2]);
    let min = pixel[0].min(pixel[1]).min(pixel[2]);
    f64::from(max - min) > COLOR_CHROMA && pixel_luma(pixel) < COLOR_INK_LUMA
}

fn max_min_chroma(pixel: &image::Rgb<u8>) -> f64 {
    let max = pixel[0].max(pixel[1]).max(pixel[2]);
    let min = pixel[0].min(pixel[1]).min(pixel[2]);
    f64::from(max - min)
}

/// Light-ink predicate for an inverted crop: pixels clearly brighter than the
/// dark fill, including saturated light strokes (for example red/yellow on
/// black) whose luma alone is low.
fn is_light_ink(pixel: &image::Rgb<u8>, background_luma: f64) -> bool {
    let threshold = background_luma + LIGHT_INK_CONTRAST;
    if pixel_luma(pixel) > threshold {
        return true;
    }
    let max = f64::from(pixel[0].max(pixel[1]).max(pixel[2]));
    max_min_chroma(pixel) > COLOR_CHROMA && max > threshold
}

/// Median luma of the crop perimeter: background surrounds glyphs, while
/// dark text on light paper and light text on dark fills are told apart by
/// this ring rather than by the whole-crop median (a dense bold glyph can
/// cover most of a tight bbox even on white paper).
fn crop_background_luma(image: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> f64 {
    let mut values: Vec<f64> = Vec::new();
    for x in x0..x1 {
        values.push(pixel_luma(image.get_pixel(x, y0)));
        if y1 - 1 != y0 {
            values.push(pixel_luma(image.get_pixel(x, y1 - 1)));
        }
    }
    for y in (y0 + 1)..(y1.saturating_sub(1)) {
        values.push(pixel_luma(image.get_pixel(x0, y)));
        if x1 - 1 != x0 {
            values.push(pixel_luma(image.get_pixel(x1 - 1, y)));
        }
    }
    if values.is_empty() {
        return 255.0;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    values[values.len() / 2]
}

/// Clamped crop of `pixel_bbox` padded by [`CROP_PAD`] (as in `_style_stats`).
fn crop_bounds(image: &RgbImage, pixel_bbox: BBox) -> Option<(u32, u32, u32, u32)> {
    if pixel_bbox.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let (width, height) = image.dimensions();
    let clamp =
        |value: f64, limit: u32| -> i64 { (value.round() as i64).clamp(0, i64::from(limit)) };
    let x0 = clamp(pixel_bbox[0], width).saturating_sub(CROP_PAD).max(0);
    let y0 = clamp(pixel_bbox[1], height).saturating_sub(CROP_PAD).max(0);
    let x1 = clamp(pixel_bbox[2], width)
        .saturating_add(CROP_PAD)
        .min(i64::from(width));
    let y1 = clamp(pixel_bbox[3], height)
        .saturating_add(CROP_PAD)
        .min(i64::from(height));
    if x1 - x0 < 4 || y1 - y0 < 4 {
        return None;
    }
    Some((x0 as u32, y0 as u32, x1 as u32, y1 as u32))
}

/// Count pixels whose full 3×3 neighbourhood is mask (3×3 erosion).
fn erosion_count(mask: &[bool], width: usize, height: usize) -> usize {
    if width < 3 || height < 3 {
        return 0;
    }
    let mut count = 0usize;
    for y in 1..height - 1 {
        let row = y * width;
        for x in 1..width - 1 {
            if mask[row + x]
                && mask[row - width + x - 1]
                && mask[row - width + x]
                && mask[row - width + x + 1]
                && mask[row + x - 1]
                && mask[row + x + 1]
                && mask[row + width + x - 1]
                && mask[row + width + x]
                && mask[row + width + x + 1]
            {
                count += 1;
            }
        }
    }
    count
}

/// Shear in `[-0.24, 0.24]` that maximises the squared horizontal projection
/// of the ink mask (the score `_style_stats` uses for italic detection).
fn best_shear(mask: &[bool], width: usize, height: usize) -> f64 {
    let offset = ((0.3 * height as f64 / 2.0).ceil() as usize) + 2;
    let projection_len = width + 2 * offset + 2;
    let half = (height as f64 - 1.0) / 2.0;
    let mut best_score = -1.0_f64;
    let mut best = 0.0_f64;
    let mut projection = vec![0.0_f64; projection_len];
    for step in 0..17 {
        let shear = -0.24 + 0.48 * step as f64 / 16.0;
        projection.fill(0.0);
        for (index, &on) in mask.iter().enumerate() {
            if !on {
                continue;
            }
            let y = index / width;
            let x = index % width;
            let shift = (shear * (y as f64 - half)).round() as i64;
            let column = x as i64 + offset as i64 + shift;
            if column >= 0 && (column as usize) < projection_len {
                projection[column as usize] += 1.0;
            }
        }
        let total: f64 = projection.iter().sum();
        if total <= 0.0 {
            continue;
        }
        let score = projection.iter().map(|value| value * value).sum::<f64>() / (total * total);
        if score > best_score {
            best_score = score;
            best = shear;
        }
    }
    best
}

/// Ink mask and erosion measurement of one OCR line crop.
struct CropStats {
    bounds: (u32, u32, u32, u32),
    width: usize,
    height: usize,
    mask: Vec<bool>,
    ink_area: usize,
    /// 3×3 erosion ratio (`e1`); only measured for area >= [`BOLD_MIN_AREA`].
    e1: Option<f64>,
    /// True when the crop is light ink on a dark filled background.
    inverted: bool,
    background_luma: f64,
}

/// Clamp an unpadded pixel bbox to the image, returning `None` when empty.
fn clamped_bounds(image: &RgbImage, pixel_bbox: BBox) -> Option<(u32, u32, u32, u32)> {
    if pixel_bbox.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let (width, height) = image.dimensions();
    let clamp = |value: f64, limit: u32| -> u32 {
        (value.round() as i64).clamp(0, i64::from(limit)) as u32
    };
    let x0 = clamp(pixel_bbox[0], width);
    let y0 = clamp(pixel_bbox[1], height);
    let x1 = clamp(pixel_bbox[2], width);
    let y1 = clamp(pixel_bbox[3], height);
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

/// Effective crop rectangle, background luma and ink polarity of one line.
struct ResolvedCrop {
    bounds: (u32, u32, u32, u32),
    background_luma: f64,
    inverted: bool,
}

/// Resolve crop bounds, background luma and polarity for one OCR line crop.
///
/// Normally the padded perimeter is the background. If a caller box covers
/// the whole dark filled cell (so the padded perimeter sees the white page
/// outside), fall back to the unpadded box when it is dominantly dark and
/// contains light ink strokes; measurement then stays inside that box so the
/// outer white page is not mistaken for light ink.
fn resolve_crop(image: &RgbImage, pixel_bbox: BBox) -> Option<ResolvedCrop> {
    let padded = crop_bounds(image, pixel_bbox)?;
    let outer = crop_background_luma(image, padded.0, padded.1, padded.2, padded.3);
    if outer < DARK_BACKGROUND_LUMA {
        return Some(ResolvedCrop {
            bounds: padded,
            background_luma: outer,
            inverted: true,
        });
    }
    let normal = || ResolvedCrop {
        bounds: padded,
        background_luma: outer,
        inverted: false,
    };
    let inner = clamped_bounds(image, pixel_bbox);
    let (ix0, iy0, ix1, iy1) = inner?;
    if (ix1 - ix0) < 2 || (iy1 - iy0) < 2 {
        return Some(normal());
    }
    // Quick subsampled rejection: an unpadded box covering a dark fill with
    // light text is mostly dark; ordinary dark text on light paper is not.
    let stride = ((((ix1 - ix0) as u64 * (iy1 - iy0) as u64).max(1) as f64) / 1024.0)
        .sqrt()
        .ceil()
        .max(1.0) as u32;
    let mut sampled = 0usize;
    let mut dark_sampled = 0usize;
    for y in (iy0..iy1).step_by(stride as usize) {
        for x in (ix0..ix1).step_by(stride as usize) {
            sampled += 1;
            if pixel_luma(image.get_pixel(x, y)) < DARK_BACKGROUND_LUMA {
                dark_sampled += 1;
            }
        }
    }
    if sampled == 0 || dark_sampled * 2 <= sampled {
        return Some(normal());
    }
    let mut lumas: Vec<f64> = Vec::new();
    for y in iy0..iy1 {
        for x in ix0..ix1 {
            lumas.push(pixel_luma(image.get_pixel(x, y)));
        }
    }
    if lumas.is_empty() {
        return Some(normal());
    }
    let mid = lumas.len() / 2;
    lumas.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    let inner_median = lumas[mid];
    if inner_median >= DARK_BACKGROUND_LUMA {
        return Some(normal());
    }
    let light_ink = (iy0..iy1)
        .flat_map(|y| (ix0..ix1).map(move |x| (x, y)))
        .filter(|&(x, y)| is_light_ink(image.get_pixel(x, y), inner_median))
        .count();
    if light_ink >= MIN_INK_AREA {
        Some(ResolvedCrop {
            bounds: (ix0, iy0, ix1, iy1),
            background_luma: inner_median,
            inverted: true,
        })
    } else {
        Some(normal())
    }
}

/// Binarise the padded crop and measure its erosion ratio (port of the
/// `mask`/`area`/`eroded`/`e1` part of `_style_stats`).
fn measure_crop(image: &RgbImage, pixel_bbox: BBox) -> Option<CropStats> {
    let ResolvedCrop {
        bounds,
        background_luma,
        inverted,
    } = resolve_crop(image, pixel_bbox)?;
    let (x0, y0, x1, y1) = bounds;
    let width = (x1 - x0) as usize;
    let height = (y1 - y0) as usize;
    let mut mask = vec![false; width * height];
    let mut ink_area = 0usize;
    for y in 0..height {
        for x in 0..width {
            let pixel = image.get_pixel(x0 + x as u32, y0 + y as u32);
            let ink = if inverted {
                is_light_ink(pixel, background_luma)
            } else {
                is_dark_ink(pixel)
            };
            if ink {
                mask[y * width + x] = true;
                ink_area += 1;
            }
        }
    }
    let e1 = if ink_area >= BOLD_MIN_AREA {
        Some(erosion_count(&mask, width, height) as f64 / ink_area as f64)
    } else {
        None
    };
    Some(CropStats {
        bounds,
        width,
        height,
        mask,
        ink_area,
        e1,
        inverted,
        background_luma,
    })
}

/// Port of the `e1_values`/`baseline_e1`/`bold_thr` block in
/// `ocr_layout.py` (lines 657–663): the lower quartile of per-line erosion
/// ratios (`area >= 100`) raises the bold threshold from 0.27 up to 0.35 on
/// pages with dense or heavy-ink glyphs. Fewer than four measurements fall
/// back to their minimum, or to 0.22 when the page has none.
fn page_bold_threshold(e1_values: &mut [f64]) -> f64 {
    e1_values.sort_by(|a, b| a.total_cmp(b));
    let baseline = if e1_values.len() >= 4 {
        e1_values[e1_values.len() / 4]
    } else if let Some(&min) = e1_values.first() {
        min
    } else {
        0.22
    };
    (baseline * 1.35)
        .max(baseline + 0.07)
        .clamp(BOLD_THRESHOLD, 0.35)
}

fn median_u8(values: &mut [u8]) -> u8 {
    values.sort_unstable();
    values[values.len() / 2]
}

/// Median RGB of the glyph-core ink pixels: anti-aliased edges fade towards
/// the background, while glyph cores keep the original fill colour. For a
/// normal light crop the darkest pixels are the core; on a dark fill the
/// brightest pixels are the light core. Grey cores map to `#000000` and
/// `#FFFFFF` respectively. Returns `None` when the crop has no ink at all.
fn estimate_ink_color(
    image: &RgbImage,
    bounds: (u32, u32, u32, u32),
    background_luma: f64,
    inverted: bool,
) -> Option<String> {
    let (x0, y0, x1, y1) = bounds;
    let width = (x1 - x0) as usize;
    let height = (y1 - y0) as usize;
    let mut pixels: Vec<(f64, [u8; 3])> = Vec::new();
    let mut extreme_luma = if inverted {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    };
    for y in 0..height {
        for x in 0..width {
            let pixel = image.get_pixel(x0 + x as u32, y0 + y as u32);
            let is_ink = if inverted {
                is_light_ink(pixel, background_luma)
            } else {
                is_colored_ink(pixel)
            };
            if !is_ink {
                continue;
            }
            let luma = pixel_luma(pixel);
            if (inverted && luma > extreme_luma) || (!inverted && luma < extreme_luma) {
                extreme_luma = luma;
            }
            pixels.push((luma, [pixel[0], pixel[1], pixel[2]]));
        }
    }
    if pixels.is_empty() {
        return None;
    }
    let mut reds: Vec<u8> = Vec::new();
    let mut greens: Vec<u8> = Vec::new();
    let mut blues: Vec<u8> = Vec::new();
    for (luma, rgb) in pixels {
        let core = if inverted {
            luma >= extreme_luma - 12.0
        } else {
            luma <= extreme_luma + 12.0
        };
        if core {
            reds.push(rgb[0]);
            greens.push(rgb[1]);
            blues.push(rgb[2]);
        }
    }
    if reds.is_empty() {
        return None;
    }
    let r = i32::from(median_u8(&mut reds));
    let g = i32::from(median_u8(&mut greens));
    let b = i32::from(median_u8(&mut blues));
    let spread = r.max(g).max(b) - r.min(g).min(b);
    Some(if spread <= GRAY_CHROMA {
        if inverted {
            "#FFFFFF".to_string()
        } else {
            "#000000".to_string()
        }
    } else {
        format!("#{r:02X}{g:02X}{b:02X}")
    })
}

/// Combine crop measurements into the public style, applying `bold_threshold`.
fn build_line_style(
    image: &RgbImage,
    pixel_bbox: BBox,
    map: &RectMap,
    stats: Option<CropStats>,
    bold_threshold: f64,
) -> LineStyle {
    let mut style = LineStyle {
        bold: false,
        italic: false,
        color: "#000000".to_string(),
        font_size: estimate_font_size(pixel_bbox, map),
    };
    let Some(stats) = stats else {
        return style;
    };
    let inverted = stats.inverted;
    let background_luma = stats.background_luma;
    if let Some(color) = estimate_ink_color(image, stats.bounds, background_luma, inverted) {
        style.color = color;
    }
    if stats.ink_area < MIN_INK_AREA {
        return style;
    }
    if let Some(e1) = stats.e1 {
        style.bold = e1 >= bold_threshold;
    }
    if stats.ink_area >= ITALIC_MIN_AREA
        && stats.width >= ITALIC_MIN_WIDTH
        && stats.height >= ITALIC_MIN_HEIGHT
    {
        style.italic = best_shear(&stats.mask, stats.width, stats.height).abs() >= ITALIC_THRESHOLD;
    }
    style
}

fn parse_hex_rgb(value: &str) -> Option<[u8; 3]> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |start: usize| u8::from_str_radix(&hex[start..start + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// Measure a crop whose cell fill is known: use the fill luma as background
/// and measure light strokes when the fill is dark/medium-dark. Returns
/// `None` for light fills or crops without enough light ink so the caller
/// falls back to normal polarity.
fn measure_crop_on_fill(image: &RgbImage, pixel_bbox: BBox, fill_luma: f64) -> Option<CropStats> {
    if !fill_luma.is_finite() || fill_luma > FILL_POLARITY_MAX_LUMA {
        return None;
    }
    let (x0, y0, x1, y1) = crop_bounds(image, pixel_bbox)?;
    let width = (x1 - x0) as usize;
    let height = (y1 - y0) as usize;
    let mut mask = vec![false; width * height];
    let mut ink_area = 0usize;
    for y in 0..height {
        for x in 0..width {
            let pixel = image.get_pixel(x0 + x as u32, y0 + y as u32);
            if is_light_ink(pixel, fill_luma) {
                mask[y * width + x] = true;
                ink_area += 1;
            }
        }
    }
    if ink_area < MIN_INK_AREA {
        return None;
    }
    let e1 = if ink_area >= BOLD_MIN_AREA {
        Some(erosion_count(&mask, width, height) as f64 / ink_area as f64)
    } else {
        None
    };
    Some(CropStats {
        bounds: (x0, y0, x1, y1),
        width,
        height,
        mask,
        ink_area,
        e1,
        inverted: true,
        background_luma: fill_luma,
    })
}

/// Estimate style of an OCR line whose cell has a known fill colour.
///
/// Medium-dark fills (for example `#4472C4`/`#64748B`) are below the automatic
/// interior dark-panel threshold but still carry light header text; seeding
/// polarity with the fill luma extracts white/light colour and bold/italic.
/// Light fills and crops without light strokes fall back to
/// [`estimate_line_style`].
pub(crate) fn estimate_line_style_on_fill(
    image: &RgbImage,
    pixel_bbox: BBox,
    map: &RectMap,
    fill: &str,
) -> LineStyle {
    let stats = parse_hex_rgb(fill)
        .map(|rgb| pixel_luma(&image::Rgb(rgb)))
        .and_then(|fill_luma| measure_crop_on_fill(image, pixel_bbox, fill_luma))
        .or_else(|| measure_crop(image, pixel_bbox));
    build_line_style(image, pixel_bbox, map, stats, BOLD_THRESHOLD)
}

/// Estimate bold/italic/colour/font size of one OCR line from its image crop.
///
/// `pixel_bbox` is in pixels of the OCR input image; `font_size` converts the
/// box height into page points with `map.sy / 0.9` and is rounded to 0.1 pt.
/// Blank or degenerate crops yield `bold=false`, `italic=false`,
/// `color="#000000"` and a font size from the bbox height. Bold uses the
/// fixed 0.27 fallback threshold; [`ocr_blocks`] derives an adaptive
/// page-level threshold via [`page_bold_threshold`].
pub fn estimate_line_style(image: &RgbImage, pixel_bbox: BBox, map: &RectMap) -> LineStyle {
    let stats = measure_crop(image, pixel_bbox);
    build_line_style(image, pixel_bbox, map, stats, BOLD_THRESHOLD)
}

/// Union of two pixel-space boxes.
fn union_bbox(a: BBox, b: BBox) -> BBox {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// Whether two OCR boxes sit on the same visual line and are adjacent enough
/// to be fragments of one detected line (split by the detector at wide
/// spaces or punctuation). Vertical overlap must be substantial and the
/// horizontal gap no wider than [`MERGE_GAP_RATIO`] of the smaller height.
fn boxes_form_one_line(a: BBox, b: BBox, max_gap_ratio: f64) -> bool {
    let height_a = (a[3] - a[1]).max(0.0);
    let height_b = (b[3] - b[1]).max(0.0);
    if height_a <= 0.0 || height_b <= 0.0 {
        return false;
    }
    // Do not attach a tiny stray line (e.g. a misread slash/period) to a
    // normal text line even when their baselines overlap.
    if height_a.max(height_b) / height_a.min(height_b) > 2.0 {
        return false;
    }
    let overlap = a[3].min(b[3]) - a[1].max(b[1]);
    if overlap < MERGE_VERTICAL_OVERLAP * height_a.min(height_b) {
        return false;
    }
    let gap = (b[0] - a[2]).max(a[0] - b[2]).max(0.0);
    gap <= max_gap_ratio * height_a.min(height_b)
}

/// Whether all boxes appear in one text column rather than two or more
/// columns separated by a persistent vertical gutter.
///
/// Justified single-column scans can split one visual line into word boxes
/// with gaps of 1-2 line heights; merging those fragments needs a larger gap
/// allowance than the conservative default. Two-column pages have a vertical
/// strip covered by at most one line (often only a full-width title) across
/// most of their height, so we keep the strict gap there.
fn is_single_column_layout(lines: &[OcrLineInput]) -> bool {
    const BINS: usize = 100;
    const MIN_GUTTER_BINS: usize = 3;
    let spans: Vec<(f64, f64)> = lines
        .iter()
        .filter(|line| {
            !line.text.trim().is_empty()
                && line.bbox[0].is_finite()
                && line.bbox[2].is_finite()
                && line.bbox[2] > line.bbox[0]
        })
        .map(|line| (line.bbox[0], line.bbox[2]))
        .collect();
    if spans.len() < 4 {
        return true;
    }
    let min_x = spans
        .iter()
        .map(|span| span.0)
        .fold(f64::INFINITY, f64::min);
    let max_x = spans
        .iter()
        .map(|span| span.1)
        .fold(f64::NEG_INFINITY, f64::max);
    let width = max_x - min_x;
    if !(width.is_finite() && width > 0.0) {
        return true;
    }
    let mut occupancy = [0usize; BINS];
    for (x0, x1) in spans {
        let start = (((x0 - min_x) / width) * (BINS - 1) as f64)
            .floor()
            .clamp(0.0, (BINS - 1) as f64) as usize;
        let end = (((x1 - min_x) / width) * (BINS - 1) as f64)
            .floor()
            .clamp(start as f64, (BINS - 1) as f64) as usize;
        for slot in &mut occupancy[start..=end] {
            *slot += 1;
        }
    }
    let mut longest = 0usize;
    let mut current = 0usize;
    for &count in &occupancy[4..BINS - 4] {
        if count <= 1 {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest < MIN_GUTTER_BINS
}

/// Join the text of two boxes of one visual line. A trailing hyphen (word
/// break inside the line) joins without a space, everything else with one.
fn join_line_text(left: &str, right: &str) -> String {
    let left = left.trim_end();
    let right = right.trim_start();
    if left.is_empty() {
        return right.to_string();
    }
    if right.is_empty() {
        return left.to_string();
    }
    if left.ends_with(['-', '\u{2010}', '\u{2011}', '\u{00AD}']) {
        format!("{left}{right}")
    } else {
        format!("{left} {right}")
    }
}

/// Merge OCR boxes that are fragments of the same visual line.
///
/// The text detector sometimes splits one printed line into several boxes
/// (at wide spaces, punctuation or small gaps). Leaving them as separate
/// lines lets paragraph grouping attach a right-hand fragment to an earlier
/// block and `reading_order` then emits the line out of sequence. Groups are
/// formed transitively (any two groups of one line with a small gap merge),
/// ordered left to right, and the merged lines are returned top to bottom.
pub fn merge_ocr_lines(lines: &[OcrLineInput]) -> Vec<OcrLineInput> {
    let max_gap_ratio = if is_single_column_layout(lines) {
        2.5
    } else {
        MERGE_GAP_RATIO
    };
    let mut order: Vec<usize> = (0..lines.len())
        .filter(|&index| !lines[index].text.trim().is_empty())
        .collect();
    order.sort_by(|&a, &b| {
        lines[a].bbox[1]
            .total_cmp(&lines[b].bbox[1])
            .then_with(|| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]))
    });
    let mut groups: Vec<Vec<usize>> = order.iter().map(|&index| vec![index]).collect();
    let mut bboxes: Vec<BBox> = order.iter().map(|&index| lines[index].bbox).collect();
    loop {
        let mut changed = false;
        for i in 0..groups.len() {
            if groups[i].is_empty() {
                continue;
            }
            for j in (i + 1)..groups.len() {
                if groups[j].is_empty() {
                    continue;
                }
                if boxes_form_one_line(bboxes[i], bboxes[j], max_gap_ratio) {
                    let members = std::mem::take(&mut groups[j]);
                    groups[i].extend(members);
                    bboxes[i] = union_bbox(bboxes[i], bboxes[j]);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut merged: Vec<OcrLineInput> = Vec::new();
    for (members, bbox) in groups
        .into_iter()
        .zip(bboxes)
        .filter(|(m, _)| !m.is_empty())
    {
        let mut members = members;
        members.sort_by(|&a, &b| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]));
        let first = &lines[members[0]];
        let mut text = String::new();
        let mut prev_bbox: Option<BBox> = None;
        let mut confidence = 0.0_f64;
        let mut weight = 0usize;
        let mut quad = first.quad;
        if members.len() > 1 {
            quad = [
                [bbox[0], bbox[1]],
                [bbox[2], bbox[1]],
                [bbox[2], bbox[3]],
                [bbox[0], bbox[3]],
            ];
        }
        for &index in &members {
            let line = &lines[index];
            if let Some(previous) = prev_bbox {
                let overlap = previous[2].min(line.bbox[2]) - previous[0].max(line.bbox[0]);
                let min_height = (previous[3] - previous[1])
                    .min(line.bbox[3] - line.bbox[1])
                    .max(1.0);
                if overlap > 0.35 * min_height {
                    let left_trimmed = text.trim_end();
                    let last = left_trimmed.chars().last();
                    let right_trimmed = line.text.trim_start();
                    let first = right_trimmed.chars().next();
                    let last_is_standalone =
                        left_trimmed
                            .char_indices()
                            .next_back()
                            .is_some_and(|(drop_index, _)| {
                                drop_index == 0
                                    || left_trimmed[..drop_index]
                                        .chars()
                                        .next_back()
                                        .is_some_and(char::is_whitespace)
                            });
                    let right_first_token_long = right_trimmed
                        .split_whitespace()
                        .next()
                        .is_some_and(|token| token.chars().count() > 1);
                    if last.is_some()
                        && last == first
                        && last_is_standalone
                        && right_first_token_long
                        && last.is_some_and(|ch| ch.is_alphanumeric())
                    {
                        let trimmed_len = left_trimmed.len();
                        if let Some((drop_index, _)) =
                            text[..trimmed_len].char_indices().next_back()
                        {
                            text.truncate(drop_index);
                            text = text.trim_end().to_string();
                        }
                    }
                }
            }
            text = join_line_text(&text, &line.text);
            prev_bbox = Some(line.bbox);
            let chars = line.text.chars().count().max(1);
            confidence += f64::from(line.confidence) * chars as f64;
            weight += chars;
        }
        let text = normalize_ocr_line_text(&text);
        merged.push(OcrLineInput {
            text,
            bbox,
            quad,
            angle: first.angle,
            confidence: if weight > 0 {
                (confidence / weight as f64) as f32
            } else {
                first.confidence
            },
        });
    }
    merged.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });
    merged
}

/// Drop tiny single-glyph OCR lines (a misread slash `/` or stray punctuation
/// between signature lines) that are far smaller than the page's text lines.
fn drop_tiny_noise_lines(lines: &mut Vec<OcrLineInput>) {
    let heights: Vec<f64> = lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .map(|line| (line.bbox[3] - line.bbox[1]).max(0.0))
        .filter(|height| height.is_finite() && *height > 0.0)
        .collect();
    if heights.len() < 5 {
        return;
    }
    let mut sorted = heights;
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    lines.retain(|line| {
        let chars = line.text.trim().chars().count();
        let height = (line.bbox[3] - line.bbox[1]).max(0.0);
        // Tiny short boxes (<= 3 chars) are stray punctuation, bullet dots or
        // hallucinated fragments like `c`/`cYl`, not real lines of text.
        !(chars <= 3 && height < median * 0.55)
    });
}

/// True when `lines[index]` is vertically separated from every line that
/// overlaps it horizontally (lines of other columns are ignored).
fn vertically_isolated(lines: &[TextLine], index: usize) -> bool {
    let Some(line) = lines.get(index) else {
        return false;
    };
    let [x0, top, x1, bottom] = line.bbox;
    if ![x0, top, x1, bottom].iter().all(|value| value.is_finite()) {
        return false;
    }
    for (other_index, other) in lines.iter().enumerate() {
        if other_index == index {
            continue;
        }
        let [ox0, otop, ox1, obottom] = other.bbox;
        if ![ox0, otop, ox1, obottom]
            .iter()
            .all(|value| value.is_finite())
        {
            continue;
        }
        let horizontal_overlap = x1.min(ox1) - x0.max(ox0);
        if horizontal_overlap <= 0.0 {
            continue;
        }
        let gap = (top - obottom).max(otop - bottom);
        let scale = line.font_size.abs().max(other.font_size.abs()).max(1.0);
        if gap < HEADING_ISOLATION_GAP * scale {
            return false;
        }
    }
    true
}

/// True when this OCR line is an isolated heading candidate and snapping its
/// font size to the body size would demote it: isolated lines identified by a
/// sufficient size ratio, bold strokes, a list/heading marker or
/// heading-shaped text keep their measured size. Tightly stacked paragraph
/// lines (even noisy tall or falsely bold ones) stay in the snap band.
fn preserves_heading_size(lines: &[TextLine], index: usize, body: f64) -> bool {
    let Some(line) = lines.get(index) else {
        return false;
    };
    if body <= 0.0 {
        return false;
    }
    let runs_bold = !line.runs.is_empty()
        && line
            .runs
            .iter()
            .filter(|run| !run.text.trim().is_empty())
            .all(|run| run.bold);
    let heading_signal = line.font_size >= body * HEADING_RATIO
        || line.bold
        || runs_bold
        || looks_like_heading_text(&line.text)
        || match_list_marker(&line.text).is_some();
    heading_signal && vertically_isolated(lines, index)
}

/// Snap an OCR line's orientation to the table-cell rotation convention:
/// 0 for horizontal, 90 bottom-to-top, 270 top-to-bottom (180 upside down).
///
/// [`OcrLineInput::angle`] is the clockwise rotation applied to make the line
/// horizontal; it matches the vector-table rotation sign. When it is absent
/// or only deskew noise, the upright-quad top edge ([`OcrLineInput::quad`])
/// gives the same rotation. Small deskew angles snap to 0.
pub(crate) fn line_rotation(line: &OcrLineInput) -> f64 {
    let snap = |degrees: f64| -> f64 {
        if !degrees.is_finite() {
            return 0.0;
        }
        let normalized = degrees.rem_euclid(360.0);
        let nearest = ((normalized / 90.0).round() * 90.0).rem_euclid(360.0);
        if (normalized - nearest).abs() <= ROTATION_SNAP_TOLERANCE {
            nearest
        } else {
            0.0
        }
    };
    if line.angle.is_finite() {
        let from_angle = snap(f64::from(line.angle));
        if from_angle != 0.0 {
            return from_angle;
        }
    }
    let [p0, p1, ..] = line.quad;
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    if !dx.is_finite() || !dy.is_finite() || (dx.abs() < 1e-6 && dy.abs() < 1e-6) {
        return 0.0;
    }
    // Image y grows downward: a 90° bottom-to-top line has its top edge
    // pointing upward, hence `-dy` for the clockwise angle.
    snap((-dy).atan2(dx).to_degrees())
}

/// Largest share of the line height a detected bullet blob may occupy.
const BULLET_MAX_RATIO: f64 = 0.55;
const BULLET_MIN_RATIO: f64 = 0.12;
/// How far left of the OCR text box a bullet mark is searched (line heights).
const BULLET_WINDOW_BEFORE: f64 = 2.2;
/// Small right allowance so a box already containing the bullet (the first
/// list item often has the mark inside its OCR box) still finds its blob.
const BULLET_WINDOW_AFTER: f64 = 0.45;
const BULLET_INSIDE_RIGHT_LIMIT: f64 = 0.45;

fn is_bullet_glyph_char(ch: char) -> bool {
    matches!(ch, '•' | '·' | '●' | '▪' | '◦' | '‣' | '∙' | '■' | '◆')
}

fn has_bullet_prefix(text: &str) -> bool {
    text.trim_start()
        .chars()
        .next()
        .is_some_and(is_bullet_glyph_char)
}

/// Find a compact dark round/square bullet blob near the line's left edge.
///
/// PP-OCR's detector misses the small bullet dots on most list items (or reads
/// the first one as `i •` and drops the rest as tiny noise), so the mark is
/// recovered from the page raster instead.
fn detect_bullet_blob(image: &RgbImage, line: &OcrLineInput, already: bool) -> Option<BBox> {
    let [x0, top, x1, bottom] = line.bbox;
    if ![x0, top, x1, bottom].iter().all(|value| value.is_finite()) {
        return None;
    }
    let height = bottom - top;
    if height < 8.0 {
        return None;
    }
    let (width, image_height) = image.dimensions();
    let wx0 = (x0 - BULLET_WINDOW_BEFORE * height).floor().max(0.0) as u32;
    let wx1 = (x0 + BULLET_WINDOW_AFTER * height)
        .ceil()
        .clamp(wx0 as f64 + 1.0, f64::from(width)) as u32;
    let wy0 = top.floor().max(0.0) as u32;
    let wy1 = bottom.ceil().clamp(0.0, f64::from(image_height)) as u32;
    if wx1 <= wx0 || wy1 <= wy0 {
        return None;
    }
    let window_width = (wx1 - wx0) as usize;
    let window_height = (wy1 - wy0) as usize;
    let mut visited = vec![false; window_width * window_height];
    let dark = |px: u32, py: u32| pixel_luma(image.get_pixel(px, py)) < INK_LUMA;
    let mut best: Option<(usize, BBox)> = None;
    for yy in 0..window_height {
        for xx in 0..window_width {
            let slot = yy * window_width + xx;
            if visited[slot] {
                continue;
            }
            let px = wx0 + xx as u32;
            let py = wy0 + yy as u32;
            if !dark(px, py) {
                visited[slot] = true;
                continue;
            }
            let mut stack = vec![(xx, yy)];
            visited[slot] = true;
            let mut min_x = xx;
            let mut max_x = xx;
            let mut min_y = yy;
            let mut max_y = yy;
            let mut count = 0usize;
            while let Some((cx, cy)) = stack.pop() {
                count += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = cx as i32 + dx;
                        let ny = cy as i32 + dy;
                        if nx < 0
                            || ny < 0
                            || nx >= window_width as i32
                            || ny >= window_height as i32
                        {
                            continue;
                        }
                        let nslot = ny as usize * window_width + nx as usize;
                        if visited[nslot] {
                            continue;
                        }
                        if !dark(wx0 + nx as u32, wy0 + ny as u32) {
                            continue;
                        }
                        visited[nslot] = true;
                        stack.push((nx as usize, ny as usize));
                    }
                }
            }
            let blob_width = (max_x - min_x + 1) as f64;
            let blob_height = (max_y - min_y + 1) as f64;
            let width_ratio = blob_width / height;
            let height_ratio = blob_height / height;
            if !(BULLET_MIN_RATIO..=BULLET_MAX_RATIO).contains(&width_ratio)
                || !(BULLET_MIN_RATIO..=BULLET_MAX_RATIO).contains(&height_ratio)
            {
                continue;
            }
            let aspect = blob_width / blob_height;
            if !(0.45..=2.2).contains(&aspect) {
                continue;
            }
            let fill = count as f64 / (blob_width * blob_height);
            if fill < 0.35 {
                continue;
            }
            let blob = [
                f64::from(wx0) + min_x as f64,
                f64::from(wy0) + min_y as f64,
                f64::from(wx0) + max_x as f64 + 1.0,
                f64::from(wy0) + max_y as f64 + 1.0,
            ];
            let center_y = (blob[1] + blob[3]) / 2.0;
            if center_y < top + 0.12 * height || center_y > bottom - 0.12 * height {
                continue;
            }
            let right_limit = if already {
                x0 + BULLET_INSIDE_RIGHT_LIMIT * height
            } else {
                x0 - 0.03 * height
            };
            if blob[2] > right_limit {
                continue;
            }
            if best.as_ref().is_none_or(|(score, _)| count > *score) {
                best = Some((count, blob));
            }
        }
    }
    best.map(|(_, blob)| blob)
}

/// Shrink the OCR detector box horizontally to the line's actual ink columns.
///
/// DBNet unclipping adds 1-6pt of horizontal padding (varying per line), which
/// shifts left indents and justified right edges; keeping the vertical box
/// unchanged preserves the calibrated font-size estimate.
fn tighten_line_horizontal_bbox(image: &RgbImage, line: &mut OcrLineInput) {
    let [x0, top, x1, bottom] = line.bbox;
    if ![x0, top, x1, bottom].iter().all(|value| value.is_finite()) {
        return;
    }
    let height = bottom - top;
    if height <= 0.0 || x1 <= x0 {
        return;
    }
    let (width, image_height) = image.dimensions();
    let sx0 = x0.floor().clamp(0.0, f64::from(width)) as u32;
    let sx1 = x1.ceil().clamp(0.0, f64::from(width)) as u32;
    let sy0 = top.floor().clamp(0.0, f64::from(image_height)) as u32;
    let sy1 = bottom.ceil().clamp(0.0, f64::from(image_height)) as u32;
    if sx1 <= sx0 || sy1 <= sy0 {
        return;
    }
    let mut min_x: Option<u32> = None;
    'columns: for x in sx0..sx1 {
        for y in sy0..sy1 {
            if pixel_luma(image.get_pixel(x, y)) < INK_LUMA {
                min_x = Some(x);
                break 'columns;
            }
        }
    }
    let max_pad = 0.6 * height;
    if let Some(min_x) = min_x {
        let ink_x0 = f64::from(min_x);
        if ink_x0 > x0 && ink_x0 - x0 <= max_pad {
            line.bbox[0] = ink_x0;
        }
    }
}

/// First dark text column after the bullet blob (pixel x), falling back to
/// `fallback` when scanning finds no ink.
fn bullet_text_start_x(image: &RgbImage, line: &OcrLineInput, blob: BBox, fallback: f64) -> f64 {
    let (_width, image_height) = image.dimensions();
    let x0 = (blob[2] + 1.0).max(0.0) as u32;
    let x1 = line.bbox[2]
        .ceil()
        .clamp(x0 as f64, f64::from(image.width())) as u32;
    let y0 = line.bbox[1].floor().max(0.0) as u32;
    let y1 = line.bbox[3]
        .ceil()
        .clamp(f64::from(y0), f64::from(image_height)) as u32;
    for x in x0..x1 {
        let mut ink = 0u32;
        for y in y0..y1 {
            if pixel_luma(image.get_pixel(x, y)) < INK_LUMA {
                ink += 1;
                if ink >= 2 {
                    return f64::from(x);
                }
            }
        }
    }
    fallback
}

/// Measure and map OCR text lines into styled page-space [`TextLine`]s.
///
/// Boxes of one visual line are merged first ([`merge_ocr_lines`]). Each line
/// is measured and styled from its pixel crop (bold threshold adapted to the
/// page's erosion-ratio baseline, as in `ocr_layout.py`), mapped into page
/// points and wrapped into a single-run [`TextLine`]. Estimated sizes within
/// ±25% of the page body size are snapped to the body size so paragraph
/// grouping does not split same-font lines at detection-height noise. Lines
/// keep their input order; [`ocr_blocks`] groups them into logical blocks.
pub fn ocr_text_lines(lines: &[OcrLineInput], ctx: &OcrLayoutContext<'_>) -> Vec<TextLine> {
    let mut merged = merge_ocr_lines(lines);
    drop_tiny_noise_lines(&mut merged);
    let mut marker_body_page: Vec<f64> = vec![0.0; merged.len()];
    for (index, line) in merged.iter_mut().enumerate() {
        let already = has_bullet_prefix(&line.text);
        if let Some(blob) = detect_bullet_blob(ctx.image, line, already) {
            let fallback = if already {
                (blob[2] + 0.45 * (line.bbox[3] - line.bbox[1])).min(line.bbox[2])
            } else {
                line.bbox[0]
            };
            let text_x = bullet_text_start_x(ctx.image, line, blob, fallback);
            marker_body_page[index] =
                ctx.map
                    .map_bbox([text_x, line.bbox[1], text_x, line.bbox[3]])[0];
            if !already {
                line.text = format!("• {}", line.text.trim_start());
            }
            if blob[0] < line.bbox[0] {
                line.bbox[0] = blob[0];
            }
        }
        tighten_line_horizontal_bbox(ctx.image, line);
    }
    let mut prepared: Vec<(&OcrLineInput, Option<CropStats>)> = Vec::with_capacity(merged.len());
    let mut e1_values: Vec<f64> = Vec::new();
    for line in &merged {
        let stats = measure_crop(ctx.image, line.bbox);
        if let Some(e1) = stats.as_ref().and_then(|value| value.e1) {
            e1_values.push(e1);
        }
        prepared.push((line, stats));
    }
    let bold_threshold = page_bold_threshold(&mut e1_values);
    let mut text_lines: Vec<TextLine> = Vec::with_capacity(prepared.len());
    for (index, (line, stats)) in prepared.into_iter().enumerate() {
        let style = build_line_style(ctx.image, line.bbox, &ctx.map, stats, bold_threshold);
        let page_bbox = ctx.map.map_bbox(line.bbox);
        let run = TextRun {
            text: line.text.clone(),
            font_name: FONT_NAME.to_string(),
            font_size: style.font_size,
            bold: style.bold,
            italic: style.italic,
            underline: false,
            color: style.color.clone(),
        };
        text_lines.push(TextLine {
            text: line.text.clone(),
            bbox: page_bbox,
            baseline: 0.0,
            marker_body_x: marker_body_page.get(index).copied().unwrap_or(0.0),
            font_size: style.font_size,
            font_name: FONT_NAME.to_string(),
            bold: style.bold,
            italic: style.italic,
            color: style.color,
            runs: vec![run],
        });
    }
    let body = body_size(&text_lines);
    if body > 0.0 {
        for index in 0..text_lines.len() {
            if preserves_heading_size(&text_lines, index, body) {
                continue;
            }
            let line = &mut text_lines[index];
            if (line.font_size - body).abs() <= body * BODY_SIZE_SNAP_TOLERANCE {
                line.font_size = body;
                for run in &mut line.runs {
                    run.font_size = body;
                }
            }
        }
    }
    text_lines
}

/// Build styled logical blocks in reading order from OCR text lines.
///
/// Lines are measured and mapped by [`ocr_text_lines`], then grouped by
/// [`classify_lines`] (heading sizes, paragraph merging, list markers) and
/// reordered by [`reading_order`]. All returned blocks are logical, with
/// `ocr_line = false`.
pub fn ocr_blocks(lines: &[OcrLineInput], ctx: &OcrLayoutContext<'_>) -> Vec<Block> {
    let text_lines = ocr_text_lines(lines, ctx);
    let blocks = classify_lines(&text_lines, ctx.page_width, ctx.page_height);
    let mut ordered = reading_order(blocks, ctx.page_width);
    for block in &mut ordered {
        block.ocr_line = false;
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn rect_map_round_trips_both_directions() {
        let map = RectMap {
            sx: 0.5,
            sy: 0.25,
            ox: 10.0,
            oy: 20.0,
        };
        let px = [4.0, 8.0, 100.0, 40.0];
        let page = map.map_bbox(px);
        assert_eq!(page, [12.0, 22.0, 60.0, 30.0]);
        assert_eq!(map.to_pixel_bbox(page), px);
    }

    #[test]
    fn blank_crop_yields_default_style_and_bbox_font_size() {
        let image = RgbImage::from_pixel(200, 100, Rgb([255, 255, 255]));
        let map = RectMap {
            sx: 1.0,
            sy: 0.5,
            ox: 0.0,
            oy: 0.0,
        };
        let style = estimate_line_style(&image, [10.0, 10.0, 100.0, 28.0], &map);
        assert!(!style.bold);
        assert!(!style.italic);
        assert_eq!(style.color, "#000000");
        // 18 px * 0.5 pt/px * 0.65 box-to-font factor.
        assert_eq!(style.font_size, 5.9);
    }

    #[test]
    fn fill_seeded_style_reads_light_bold_text_on_medium_fill() {
        let mut image = RgbImage::from_pixel(180, 90, Rgb([68, 114, 196]));
        for x in [20u32, 34, 48] {
            for y in 20..52 {
                for px in x..x + 6 {
                    image.put_pixel(px, y, Rgb([255, 255, 255]));
                }
            }
        }
        let map = RectMap {
            sx: 1.0,
            sy: 1.0,
            ox: 0.0,
            oy: 0.0,
        };
        let style = estimate_line_style_on_fill(&image, [20.0, 20.0, 54.0, 52.0], &map, "#4472C4");
        assert_eq!(style.color, "#FFFFFF");
        assert!(style.bold);
        // Without the fill seed the automatic dark-panel threshold is not
        // reached, so the fill itself is read as dark ink.
        let automatic = estimate_line_style(&image, [20.0, 20.0, 54.0, 52.0], &map);
        assert_ne!(automatic.color, "#FFFFFF");
        // A light fill must keep normal dark-ink estimation.
        let light = RgbImage::from_pixel(60, 40, Rgb([255, 255, 255]));
        let style = estimate_line_style_on_fill(&light, [10.0, 10.0, 40.0, 28.0], &map, "#DBEAFE");
        assert_eq!(style.color, "#000000");
    }

    #[test]
    fn page_bold_threshold_matches_upstream_baseline_rules() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(page_bold_threshold(&mut []), 0.297));
        assert!(close(page_bold_threshold(&mut [0.20]), 0.27));
        assert!(close(page_bold_threshold(&mut [0.24]), 0.324));
        assert!(close(
            page_bold_threshold(&mut [0.40, 0.10, 0.20, 0.30]),
            0.27
        ));
        assert!(close(
            page_bold_threshold(&mut [0.23, 0.21, 0.22, 0.20]),
            0.2835
        ));
        assert!(close(
            page_bold_threshold(&mut [0.60, 0.30, 0.32, 0.50]),
            0.35
        ));
    }

    #[test]
    fn degenerate_and_out_of_bounds_bboxes_do_not_panic() {
        let image = RgbImage::from_pixel(50, 50, Rgb([0, 0, 0]));
        let map = RectMap {
            sx: 1.0,
            sy: 1.0,
            ox: 0.0,
            oy: 0.0,
        };
        for bbox in [
            [0.0, 0.0, 0.0, 0.0],
            [40.0, 40.0, 10.0, 10.0],
            [-100.0, -100.0, -50.0, -50.0],
            [10.0, 10.0, 500.0, 500.0],
            [f64::NAN, 0.0, 10.0, 10.0],
        ] {
            let style = estimate_line_style(&image, bbox, &map);
            assert!(style.font_size >= 0.0);
            assert!(style.color.starts_with('#') && style.color.len() == 7);
        }
        assert_eq!(
            estimate_line_style(&image, [10.0, 10.0, 20.0, 20.0], &map).color,
            "#000000"
        );
    }

    fn ocr_input(text: &str, bbox: BBox) -> OcrLineInput {
        OcrLineInput {
            text: text.to_string(),
            bbox,
            quad: [
                [bbox[0], bbox[1]],
                [bbox[2], bbox[1]],
                [bbox[2], bbox[3]],
                [bbox[0], bbox[3]],
            ],
            angle: 0.0,
            confidence: 0.9,
        }
    }

    #[test]
    fn merge_ocr_lines_joins_line_fragments_in_left_to_right_order() {
        // Fragments of one line arrive in a jittered top order; joining is
        // transitive across the small gaps between them.
        let lines = vec![
            ocr_input("заседаниях,", [205.0, 178.0, 319.0, 192.0]),
            ocr_input("137–167-M", [122.0, 179.0, 175.0, 191.0]),
            ocr_input("состоявшихся,", [320.0, 179.5, 389.0, 191.5]),
            ocr_input("И", [178.0, 180.0, 205.0, 191.0]),
            ocr_input("соответственно,", [397.0, 179.0, 475.0, 191.0]),
            // Next line below must stay separate.
            ocr_input("30 сентября — 18 октября", [122.0, 190.0, 475.0, 204.0]),
        ];
        let merged = merge_ocr_lines(&lines);
        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged[0].text,
            "137–167-M и заседаниях, состоявшихся, соответственно,"
        );
        assert_eq!(
            merged[0].bbox,
            [122.0, 178.0, 475.0, 192.0],
            "merged bbox is the union of its fragments"
        );
        assert_eq!(merged[1].text, "30 сентября — 18 октября");
    }

    #[test]
    fn merge_ocr_lines_keeps_columns_and_table_cells_separate() {
        // Wide horizontal gap: separate columns on the same baseline.
        let columns = vec![
            ocr_input("Left column", [50.0, 100.0, 200.0, 115.0]),
            ocr_input("Right column", [320.0, 100.0, 480.0, 115.0]),
        ];
        let merged = merge_ocr_lines(&columns);
        assert_eq!(merged.len(), 2);
        // Table cells close enough vertically but far apart horizontally.
        let cells = vec![
            ocr_input("A", [50.0, 200.0, 90.0, 214.0]),
            ocr_input("123", [160.0, 200.0, 200.0, 214.0]),
        ];
        assert_eq!(merge_ocr_lines(&cells).len(), 2);
    }

    #[test]
    fn merge_ocr_lines_hyphenated_fragments_join_without_space() {
        let lines = vec![
            ocr_input("международ-", [100.0, 50.0, 220.0, 64.0]),
            ocr_input("ный билль", [222.0, 50.0, 320.0, 64.0]),
        ];
        let merged = merge_ocr_lines(&lines);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].text, "международ-ный билль");
    }

    #[test]
    fn merge_ocr_lines_joins_justified_single_column_fragments() {
        // Full-width lines establish a single-column page; a justified bullet
        // split by the detector at large word spaces is rejoined left-to-right.
        let lines = vec![
            ocr_input(
                "Long single-column body line one across the page",
                [100.0, 80.0, 565.0, 94.0],
            ),
            ocr_input(
                "Long single-column body line two across the page",
                [100.0, 100.0, 565.0, 114.0],
            ),
            ocr_input(
                "Long single-column body line three across the page",
                [100.0, 120.0, 565.0, 134.0],
            ),
            ocr_input("совершение", [490.0, 140.0, 564.1, 154.6]),
            ocr_input("ответственности", [334.6, 140.0, 433.4, 152.7]),
            ocr_input("обеспечение", [121.5, 140.0, 199.1, 154.6]),
            ocr_input("за", [451.1, 140.0, 472.8, 152.7]),
            ocr_input("неотвратимости", [218.6, 140.0, 312.9, 152.7]),
        ];
        let merged = merge_ocr_lines(&lines);
        assert_eq!(merged.len(), 4, "{merged:?}");
        let justified = merged
            .iter()
            .find(|line| line.text.contains("обеспечение"))
            .expect("merged justified row");
        assert_eq!(
            justified.text,
            "обеспечение неотвратимости ответственности за совершение"
        );
    }

    #[test]
    fn merge_ocr_lines_keeps_two_column_fragments_separate() {
        let mut lines = Vec::new();
        for row in 0..4 {
            let y = 100.0 + row as f64 * 18.0;
            lines.push(ocr_input("Left column line", [50.0, y, 200.0, y + 15.0]));
            lines.push(ocr_input("Right column line", [220.0, y, 370.0, y + 15.0]));
        }
        let merged = merge_ocr_lines(&lines);
        assert_eq!(merged.len(), 8, "{merged:?}");
    }

    #[test]
    fn drop_tiny_noise_lines_removes_stray_single_glyph_but_keeps_normal_text() {
        let mut lines = vec![
            ocr_input("Обычная строка текста", [100.0, 100.0, 400.0, 116.0]),
            ocr_input("Ещё одна обычная строка", [100.0, 130.0, 400.0, 146.0]),
            ocr_input("Третья обычная строка", [100.0, 160.0, 400.0, 176.0]),
            ocr_input("Четвёртая строка", [100.0, 190.0, 400.0, 206.0]),
            ocr_input("Пятая строка", [100.0, 220.0, 400.0, 236.0]),
            ocr_input("Г", [189.0, 212.5, 196.4, 218.9]),
            ocr_input("cYl", [209.2, 195.7, 217.7, 202.4]),
        ];
        drop_tiny_noise_lines(&mut lines);
        assert_eq!(lines.len(), 5);
        assert!(lines
            .iter()
            .all(|line| line.text != "Г" && line.text != "cYl"));
        // A normal-height single-character footnote digit is not dropped.
        let mut with_digit = vec![
            ocr_input("Обычная строка", [100.0, 100.0, 400.0, 116.0]),
            ocr_input("Вторая строка", [100.0, 130.0, 400.0, 146.0]),
            ocr_input("Третья строка", [100.0, 160.0, 400.0, 176.0]),
            ocr_input("Четвёртая строка", [100.0, 190.0, 400.0, 206.0]),
            ocr_input("5", [300.0, 220.0, 320.0, 236.0]),
        ];
        drop_tiny_noise_lines(&mut with_digit);
        assert_eq!(with_digit.len(), 5);
    }

    #[test]
    fn merge_ocr_lines_dedupes_overlapping_boundary_character() {
        // Detector boxes can overlap so the left fragment also captured the
        // first letter of the next word (`...эффективности у` + `управления,`).
        let lines = vec![
            ocr_input("alpha u", [100.0, 100.0, 300.0, 120.0]),
            ocr_input("upstream gamma", [280.0, 100.0, 360.0, 120.0]),
        ];
        let merged = merge_ocr_lines(&lines);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].text, "alpha upstream gamma");
    }

    #[test]
    fn ocr_bullet_blobs_become_separate_bullet_blocks() {
        use image::Rgb;
        use unidoc_model::BlockKind;
        let mut img = RgbImage::from_pixel(600, 300, Rgb([255, 255, 255]));
        for (bx, by) in [(60u32, 108u32), (60, 178)] {
            for y in by..by + 12 {
                for x in bx..bx + 12 {
                    img.put_pixel(x, y, Rgb([0, 0, 0]));
                }
            }
        }
        for x in 85..220u32 {
            for y in 112..118 {
                img.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
        for x in 85..220u32 {
            for y in 182..188 {
                img.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
        let ctx = OcrLayoutContext {
            image: &img,
            page_width: 600.0,
            page_height: 300.0,
            map: RectMap {
                sx: 1.0,
                sy: 1.0,
                ox: 0.0,
                oy: 0.0,
            },
        };
        let lines = vec![
            ocr_input("First item", [85.0, 100.0, 300.0, 130.0]),
            ocr_input("Second item", [85.0, 170.0, 300.0, 200.0]),
        ];
        let blocks = ocr_blocks(&lines, &ctx);
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(blocks.iter().all(|block| block.kind == BlockKind::Bullet));
        assert!(blocks.iter().all(|block| block.marker == "•"));
        assert_eq!(blocks[0].text, "First item");
        assert_eq!(blocks[1].text, "Second item");
        assert!(blocks[0].lines[0].text.starts_with("• "));
        assert!(blocks[0].lines[0].marker_body_x >= 84.0);
        assert!(blocks[0].lines[0].bbox[0] <= 60.5);
    }
}
