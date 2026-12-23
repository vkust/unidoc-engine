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
use unidoc_model::{BBox, Block, TextLine, TextRun};

use crate::blocks::classify_lines;
use crate::columns::reading_order;

/// Font name reported for OCR lines (the rendered font is unknown).
const FONT_NAME: &str = "Arial";

/// Luma below which a pixel counts as dark ink (same threshold as
/// `ocr_layout.py::_style_stats`).
const INK_LUMA: f64 = 165.0;
/// Bright saturated pixels (for example yellow) are ink even above
/// [`INK_LUMA`], as long as they stay below this luma.
const COLOR_INK_LUMA: f64 = 235.0;
/// Minimum channel spread for a bright pixel to count as coloured ink.
const COLOR_CHROMA: f64 = 60.0;
/// Ink pixels needed before the crop is treated as containing glyphs.
const MIN_INK_AREA: usize = 20;
/// 3×3 erosion ratio above which strokes are bold. Matches the default
/// `bold_thr` of `ocr_layout.py` when no document baseline is available.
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

fn estimate_font_size(pixel_bbox: BBox, map: &RectMap) -> f64 {
    let height = pixel_bbox[3] - pixel_bbox[1];
    if !height.is_finite() || height <= 0.0 || !map.sy.is_finite() || map.sy <= 0.0 {
        return 0.0;
    }
    round1(height * map.sy / 0.9)
}

fn pixel_luma(pixel: &image::Rgb<u8>) -> f64 {
    0.299 * f64::from(pixel[0]) + 0.587 * f64::from(pixel[1]) + 0.114 * f64::from(pixel[2])
}

fn is_ink(pixel: &image::Rgb<u8>) -> bool {
    let luma = pixel_luma(pixel);
    if luma < INK_LUMA {
        return true;
    }
    let max = pixel[0].max(pixel[1]).max(pixel[2]);
    let min = pixel[0].min(pixel[1]).min(pixel[2]);
    f64::from(max - min) > COLOR_CHROMA && luma < COLOR_INK_LUMA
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

fn median_u8(values: &mut [u8]) -> u8 {
    values.sort_unstable();
    values[values.len() / 2]
}

/// Median RGB of the darkest ink pixels: anti-aliased edges fade towards the
/// background, while glyph cores keep the original fill colour.
fn core_ink_color(
    image: &RgbImage,
    origin: (u32, u32),
    width: usize,
    mask: &[bool],
    min_luma: f64,
) -> String {
    let mut reds: Vec<u8> = Vec::new();
    let mut greens: Vec<u8> = Vec::new();
    let mut blues: Vec<u8> = Vec::new();
    for (index, &on) in mask.iter().enumerate() {
        if !on {
            continue;
        }
        let x = origin.0 + (index % width) as u32;
        let y = origin.1 + (index / width) as u32;
        let pixel = image.get_pixel(x, y);
        if pixel_luma(pixel) <= min_luma + 12.0 {
            reds.push(pixel[0]);
            greens.push(pixel[1]);
            blues.push(pixel[2]);
        }
    }
    if reds.is_empty() {
        return "#000000".to_string();
    }
    let r = i32::from(median_u8(&mut reds));
    let g = i32::from(median_u8(&mut greens));
    let b = i32::from(median_u8(&mut blues));
    let spread = r.max(g).max(b) - r.min(g).min(b);
    if spread <= GRAY_CHROMA {
        "#000000".to_string()
    } else {
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

/// Estimate bold/italic/colour/font size of one OCR line from its image crop.
///
/// `pixel_bbox` is in pixels of the OCR input image; `font_size` converts the
/// box height into page points with `map.sy / 0.9` and is rounded to 0.1 pt.
/// Blank or degenerate crops yield `bold=false`, `italic=false`,
/// `color="#000000"` and a font size from the bbox height.
pub fn estimate_line_style(image: &RgbImage, pixel_bbox: BBox, map: &RectMap) -> LineStyle {
    let mut style = LineStyle {
        bold: false,
        italic: false,
        color: "#000000".to_string(),
        font_size: estimate_font_size(pixel_bbox, map),
    };
    let Some((x0, y0, x1, y1)) = crop_bounds(image, pixel_bbox) else {
        return style;
    };
    let width = (x1 - x0) as usize;
    let height = (y1 - y0) as usize;
    let mut mask = vec![false; width * height];
    let mut ink_area = 0usize;
    let mut min_luma = f64::INFINITY;
    for y in 0..height {
        for x in 0..width {
            let pixel = image.get_pixel(x0 + x as u32, y0 + y as u32);
            if is_ink(pixel) {
                mask[y * width + x] = true;
                ink_area += 1;
                let luma = pixel_luma(pixel);
                if luma < min_luma {
                    min_luma = luma;
                }
            }
        }
    }
    if ink_area == 0 {
        return style;
    }
    style.color = core_ink_color(image, (x0, y0), width, &mask, min_luma);
    if ink_area < MIN_INK_AREA {
        return style;
    }
    if ink_area >= BOLD_MIN_AREA {
        let eroded = erosion_count(&mask, width, height);
        let e1 = eroded as f64 / ink_area as f64;
        style.bold = e1 >= BOLD_THRESHOLD;
    }
    if ink_area >= ITALIC_MIN_AREA && width >= ITALIC_MIN_WIDTH && height >= ITALIC_MIN_HEIGHT {
        style.italic = best_shear(&mask, width, height).abs() >= ITALIC_THRESHOLD;
    }
    style
}

/// Build styled logical blocks in reading order from OCR text lines.
///
/// Each line is styled from its pixel crop, mapped into page points and
/// wrapped into a single-run [`TextLine`]. Lines are then grouped by
/// [`classify_lines`] (heading sizes, paragraph merging, list markers) and
/// reordered by [`reading_order`]. All returned blocks are logical, with
/// `ocr_line = false`.
pub fn ocr_blocks(lines: &[OcrLineInput], ctx: &OcrLayoutContext<'_>) -> Vec<Block> {
    let mut text_lines: Vec<TextLine> = Vec::with_capacity(lines.len());
    for line in lines {
        if line.text.trim().is_empty() {
            continue;
        }
        let style = estimate_line_style(ctx.image, line.bbox, &ctx.map);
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
            font_size: style.font_size,
            font_name: FONT_NAME.to_string(),
            bold: style.bold,
            italic: style.italic,
            color: style.color,
            runs: vec![run],
        });
    }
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
        assert_eq!(style.font_size, 10.0);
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
}
