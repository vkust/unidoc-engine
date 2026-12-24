//! DBNet text detection (PP-OCR mobile detector).
//!
//! Input: RGB image. The image is resized so its long side is at most 960 px
//! and both sides are multiples of 32, normalized with ImageNet mean/std into
//! an NCHW f32 tensor. The model outputs a single-channel probability map;
//! text boxes are extracted from 8-connected components above 0.3, filtered
//! by box score (>= 0.6); each box is expanded ("unclipped") by
//! `area * 1.5 / perimeter` and mapped back to the original image pixels.

use std::sync::Mutex;

use image::imageops::{self, FilterType};
use image::RgbImage;
use ort::session::Session;

use crate::ocr::run_f32;
use crate::OcrError;

/// Long side limit for the detector input.
pub(crate) const DET_MAX_SIDE: f32 = 960.0;
/// Probability threshold for the binarized map.
pub(crate) const DET_THRESH: f32 = 0.3;
/// Minimum mean probability inside a component to keep it.
pub(crate) const DET_BOX_THRESH: f32 = 0.6;
/// DBNet unclip ratio.
pub(crate) const DET_UNCLIP_RATIO: f32 = 1.5;
/// Maximum number of tiles in one tiled detection pass (bounds CPU/RAM).
pub(crate) const DET_MAX_TILES: usize = 4;
/// Tile grid side for the tiled pass (2x2 overlapping tiles).
pub(crate) const DET_TILE_GRID: usize = 2;
/// Fraction of a tile shared with its neighbour along each axis.
pub(crate) const DET_TILE_OVERLAP: f32 = 0.6;
/// Maximum number of boxes returned by a detection pass.
pub(crate) const DET_MAX_BOXES: usize = 1200;
/// IoU at or above which boxes from different passes are duplicates.
pub(crate) const DET_DEDUPE_IOU: f32 = 0.45;
/// Intersection over the smaller box area at or above which a box counts as
/// contained in (and therefore duplicate of) another box.
pub(crate) const DET_DEDUPE_CONTAINMENT: f32 = 0.7;
/// Boxes within this distance of an interior tile edge are clipped fragments.
const DET_TILE_CLIP_MARGIN: f32 = 1.5;
/// Minimum image side for the tiled retry (tiles of tiny images gain nothing).
const DET_TILED_MIN_SIDE: u32 = 64;
/// Minimum estimated text bands for the "few boxes on a dense page" trigger.
const DET_TILED_MIN_BANDS: usize = 8;
/// Long side of the sampled working image used to count text bands.
const DET_BANDS_WORKING_SIDE: u32 = 640;

const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

/// One detected text region in pixel coordinates (top-left origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DetBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub score: f32,
}

impl DetBox {
    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }
}

/// Axis-aligned tile rectangle in image pixels (`x1`/`y1` exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TileRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl TileRect {
    pub fn width(&self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    pub fn height(&self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }
}

/// Generate a `grid × grid` overlapping tile grid covering `w × h`.
///
/// Adjacent tiles overlap by `overlap` (fraction of a tile, clamped to
/// `0..=0.9`); for `grid = 2` and `overlap = 0.6` each tile is
/// `side / 1.4` wide and the two columns share 60% of their width. The grid
/// side is capped so the result never exceeds [`DET_MAX_TILES`]. Degenerate
/// inputs (zero dimensions or grid) yield an empty vector; `grid <= 1` yields
/// the whole image as one tile.
pub(crate) fn tile_grid(w: u32, h: u32, grid: usize, overlap: f32) -> Vec<TileRect> {
    if w == 0 || h == 0 || grid == 0 {
        return Vec::new();
    }
    // Largest square grid that still fits into the tile budget (>= 1).
    let max_grid = (1..=grid)
        .take_while(|g| g.saturating_mul(*g) <= DET_MAX_TILES)
        .last()
        .unwrap_or(1);
    let grid = grid.min(max_grid.max(1));
    if grid <= 1 {
        return vec![TileRect {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
        }];
    }
    let overlap = if overlap.is_finite() {
        overlap.clamp(0.0, 0.9)
    } else {
        0.0
    };
    let denom = 1.0 + (grid - 1) as f32 * (1.0 - overlap);
    let tw = ((w as f32 / denom).round() as u32).clamp(1, w);
    let th = ((h as f32 / denom).round() as u32).clamp(1, h);
    let position = |side: u32, tile: u32, index: usize| -> u32 {
        let max_start = side.saturating_sub(tile);
        ((max_start as f32) * index as f32 / (grid - 1) as f32).round() as u32
    };
    let mut tiles = Vec::with_capacity(grid * grid);
    for gy in 0..grid {
        for gx in 0..grid {
            let x0 = position(w, tw, gx);
            let y0 = position(h, th, gy);
            let rect = TileRect {
                x0,
                y0,
                x1: (x0 + tw).min(w),
                y1: (y0 + th).min(h),
            };
            if rect.x0 < rect.x1
                && rect.y0 < rect.y1
                && !tiles.contains(&rect)
                && tiles.len() < DET_MAX_TILES
            {
                tiles.push(rect);
            }
        }
    }
    tiles
}

/// Whether `bbox` touches an interior tile boundary and is therefore a
/// clipped fragment of a line crossing into the neighbouring tile. Edges that
/// coincide with the full image border are never considered clipped.
pub(crate) fn is_clipped_by_tile(
    bbox: &DetBox,
    tile: TileRect,
    img_w: u32,
    img_h: u32,
    margin: f32,
) -> bool {
    let margin = if margin.is_finite() {
        margin.max(0.0)
    } else {
        0.0
    };
    let left = tile.x0 > 0 && bbox.x0 <= tile.x0 as f32 + margin;
    let top = tile.y0 > 0 && bbox.y0 <= tile.y0 as f32 + margin;
    let right = tile.x1 < img_w && bbox.x1 >= tile.x1 as f32 - margin;
    let bottom = tile.y1 < img_h && bbox.y1 >= tile.y1 as f32 - margin;
    left || top || right || bottom
}

fn box_area(b: &DetBox) -> f32 {
    b.width() * b.height()
}

fn intersection_area(a: &DetBox, b: &DetBox) -> f32 {
    let iw = a.x1.min(b.x1) - a.x0.max(b.x0);
    let ih = a.y1.min(b.y1) - a.y0.max(b.y0);
    if iw <= 0.0 || ih <= 0.0 {
        0.0
    } else {
        iw * ih
    }
}

fn is_duplicate_box(a: &DetBox, b: &DetBox, iou_thresh: f32, containment_thresh: f32) -> bool {
    let inter = intersection_area(a, b);
    if inter <= 0.0 {
        return false;
    }
    let area_a = box_area(a);
    let area_b = box_area(b);
    let union = area_a + area_b - inter;
    let iou = if union > 0.0 { inter / union } else { 0.0 };
    let min_area = area_a.min(area_b);
    let containment = if min_area > 0.0 {
        inter / min_area
    } else {
        0.0
    };
    iou >= iou_thresh || containment >= containment_thresh
}

fn box_is_valid(b: &DetBox) -> bool {
    b.x0.is_finite()
        && b.y0.is_finite()
        && b.x1.is_finite()
        && b.y1.is_finite()
        && b.x1 > b.x0
        && b.y1 > b.y0
        && b.score.is_finite()
}

/// Merge boxes from a full-image pass (`primary`) with boxes from tiled /
/// multi-scale passes (`extra`).
///
/// Primary boxes are kept as-is; extra boxes are considered highest score
/// first and dropped when they duplicate an accepted box by IoU or
/// containment. The result is capped to `max_boxes` (highest scores survive)
/// and sorted top-to-bottom, left-to-right. Non-finite/degenerate boxes are
/// ignored and never panic the arithmetic.
pub(crate) fn merge_det_boxes(
    primary: &[DetBox],
    extra: &[DetBox],
    iou_thresh: f32,
    containment_thresh: f32,
    max_boxes: usize,
) -> Vec<DetBox> {
    if max_boxes == 0 {
        return Vec::new();
    }
    let mut accepted: Vec<DetBox> = Vec::new();
    for b in primary.iter().filter(|b| box_is_valid(b)) {
        accepted.push(*b);
    }
    let mut extras: Vec<DetBox> = extra.iter().filter(|b| box_is_valid(b)).copied().collect();
    extras.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.y0.total_cmp(&b.y0))
            .then_with(|| a.x0.total_cmp(&b.x0))
    });
    let scan_limit = accepted.len().saturating_add(extras.len());
    let cap_scan = max_boxes.saturating_mul(4).max(max_boxes);
    for b in extras {
        if accepted.len() >= cap_scan.min(scan_limit) {
            break;
        }
        if accepted
            .iter()
            .any(|a| is_duplicate_box(a, &b, iou_thresh, containment_thresh))
        {
            continue;
        }
        accepted.push(b);
    }
    if accepted.len() > max_boxes {
        accepted.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.y0.total_cmp(&b.y0))
                .then_with(|| a.x0.total_cmp(&b.x0))
        });
        accepted.truncate(max_boxes);
    }
    accepted.sort_by(|a, b| a.y0.total_cmp(&b.y0).then_with(|| a.x0.total_cmp(&b.x0)));
    accepted
}

/// Estimate the number of horizontal dark-ink text bands on `image`.
///
/// A cheap subsampled row projection (long side ≤ 640): rows with at least
/// ~1.6% dark pixels (luma < 160, minimum 2 samples) are ink rows, and
/// consecutive ink rows form one band. Used only as a retry hint for tiled
/// detection; it never affects recognition quality.
pub(crate) fn estimate_text_bands(image: &RgbImage) -> usize {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return 0;
    }
    let long = w.max(h);
    let scale = (DET_BANDS_WORKING_SIDE as f64 / f64::from(long)).min(1.0);
    let rows = ((f64::from(h) * scale).round() as u32).max(1);
    let cols = ((f64::from(w) * scale).round() as u32).max(1);
    let step_x = (w / cols).max(1);
    let step_y = (h / rows).max(1);
    let sampled_cols = w.div_ceil(step_x);
    let min_dark = 2u32.max((sampled_cols * 8).div_ceil(500));
    let mut bands = 0usize;
    let mut in_band = false;
    let mut y = step_y / 2;
    while y < h {
        let mut dark = 0u32;
        let mut x = step_x / 2;
        while x < w {
            let px = image.get_pixel(x, y);
            let luma =
                (77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2]) + 128) >> 8;
            if luma < 160 {
                dark += 1;
                if dark >= min_dark {
                    break;
                }
            }
            x += step_x;
        }
        let ink = dark >= min_dark;
        if ink && !in_band {
            bands += 1;
        }
        in_band = ink;
        y += step_y;
    }
    bands
}

/// Whether the full-image detection result on `image` should trigger a tiled
/// retry: either nothing was detected on a page that clearly has ink, or a
/// dense page (many text bands) yielded far fewer boxes than lines (detector
/// missed small/low-contrast text). Clean pages whose boxes already cover
/// their text bands never pay for the extra tile passes.
pub(crate) fn should_retry_tiled(image: &RgbImage, found_boxes: usize) -> bool {
    let (w, h) = image.dimensions();
    if w.min(h) < DET_TILED_MIN_SIDE {
        return false;
    }
    let bands = estimate_text_bands(image);
    if bands == 0 {
        return false;
    }
    if found_boxes == 0 {
        return true;
    }
    bands >= DET_TILED_MIN_BANDS && found_boxes * 2 < bands
}

/// DBNet detector wrapping a reusable ONNX Runtime session.
#[derive(Debug)]
pub(crate) struct Detector {
    session: Mutex<Session>,
}

impl Detector {
    pub fn new(session: Session) -> Result<Self, OcrError> {
        if session.inputs().len() != 1 || session.outputs().is_empty() {
            return Err(OcrError::Model(
                "detector model must have exactly one input and at least one output".into(),
            ));
        }
        match session.inputs()[0].dtype() {
            ort::value::ValueType::Tensor { shape, .. }
                if shape.len() == 4 && (shape[1] == 3 || shape[1] < 0) => {}
            other => {
                return Err(OcrError::Model(format!(
                    "detector model: expected NCHW image input, got {other:?}"
                )));
            }
        }
        Ok(Self {
            session: Mutex::new(session),
        })
    }

    /// Detect text boxes in `image`; coordinates are pixels of `image`.
    pub fn detect(&self, image: &RgbImage) -> Result<Vec<DetBox>, OcrError> {
        self.detect_on(image, false)
    }

    /// Detect boxes on one image (or tile); coordinates are pixels of `image`.
    /// `allow_upscale` lets small tiles upscale toward the 960 px long-side
    /// cap so tiny text inside a tile is seen at a larger effective scale.
    fn detect_on(&self, image: &RgbImage, allow_upscale: bool) -> Result<Vec<DetBox>, OcrError> {
        let (ow, oh) = image.dimensions();
        if ow == 0 || oh == 0 {
            return Ok(Vec::new());
        }
        let (rw, rh) = det_input_dims_with(ow, oh, DET_MAX_SIDE, allow_upscale);
        let resized = if (rw, rh) == (ow, oh) {
            image.clone()
        } else {
            imageops::resize(image, rw, rh, FilterType::Triangle)
        };
        let input = imagenet_nchw(&resized);
        let (shape, data) = run_f32(&self.session, [1, 3, rh as usize, rw as usize], input)?;
        let expected = rw as usize * rh as usize;
        if data.len() != expected
            || (shape.len() == 4 && (shape[2] as u32 != rh || shape[3] as u32 != rw))
        {
            return Err(OcrError::Inference(format!(
                "detector output shape {shape:?} does not match input {rw}x{rh}"
            )));
        }
        let mut boxes = boxes_from_prob(
            &data,
            rw as usize,
            rh as usize,
            DET_THRESH,
            DET_BOX_THRESH,
            DET_UNCLIP_RATIO,
        );
        let sx = ow as f32 / rw as f32;
        let sy = oh as f32 / rh as f32;
        for b in &mut boxes {
            b.x0 *= sx;
            b.x1 *= sx;
            b.y0 *= sy;
            b.y1 *= sy;
        }
        Ok(boxes)
    }

    /// Run detection on an overlapping 2x2 tile grid (60% overlap, tiles
    /// upscaled when small) and merge the tile boxes with the `full` pass
    /// result. Tile fragments clipped at interior tile boundaries are dropped;
    /// duplicates are removed by IoU/containment and the merged list is capped.
    pub fn detect_tiled(&self, image: &RgbImage, full: &[DetBox]) -> Result<Vec<DetBox>, OcrError> {
        let (w, h) = image.dimensions();
        if w == 0 || h == 0 {
            return Ok(Vec::new());
        }
        let tiles = tile_grid(w, h, DET_TILE_GRID, DET_TILE_OVERLAP);
        let mut extras: Vec<DetBox> = Vec::new();
        for tile in tiles {
            if tile.width() == w && tile.height() == h {
                continue; // the full pass already covered this region
            }
            let crop =
                imageops::crop_imm(image, tile.x0, tile.y0, tile.width(), tile.height()).to_image();
            let local = self.detect_on(&crop, true)?;
            for mut b in local {
                b.x0 = (b.x0 + tile.x0 as f32).clamp(0.0, w as f32);
                b.y0 = (b.y0 + tile.y0 as f32).clamp(0.0, h as f32);
                b.x1 = (b.x1 + tile.x0 as f32).clamp(0.0, w as f32);
                b.y1 = (b.y1 + tile.y0 as f32).clamp(0.0, h as f32);
                if is_clipped_by_tile(&b, tile, w, h, DET_TILE_CLIP_MARGIN) {
                    continue;
                }
                if b.width() < 3.0 || b.height() < 3.0 {
                    continue;
                }
                extras.push(b);
                if extras.len() >= DET_MAX_BOXES {
                    break;
                }
            }
            if extras.len() >= DET_MAX_BOXES {
                break;
            }
        }
        Ok(merge_det_boxes(
            full,
            &extras,
            DET_DEDUPE_IOU,
            DET_DEDUPE_CONTAINMENT,
            DET_MAX_BOXES,
        ))
    }
}

/// Detector input dimensions with an explicit long-side cap; optionally
/// upscales images smaller than the cap (used by tile passes).
fn det_input_dims_with(w: u32, h: u32, max_side: f32, allow_upscale: bool) -> (u32, u32) {
    let long = w.max(h) as f32;
    if long <= 0.0 || !max_side.is_finite() || max_side <= 0.0 {
        return (32, 32);
    }
    let ratio = (max_side / long).min(if allow_upscale { f32::INFINITY } else { 1.0 });
    let rw = (((w as f32 * ratio) / 32.0).round() as u32).max(1) * 32;
    let rh = (((h as f32 * ratio) / 32.0).round() as u32).max(1) * 32;
    (rw, rh)
}

/// RGB8 -> NCHW f32 normalized with ImageNet mean/std.
fn imagenet_nchw(image: &RgbImage) -> Vec<f32> {
    let (w, h) = image.dimensions();
    let plane = w as usize * h as usize;
    let mut out = vec![0.0f32; 3 * plane];
    for y in 0..h {
        for x in 0..w {
            let px = image.get_pixel(x, y);
            let idx = y as usize * w as usize + x as usize;
            for c in 0..3 {
                let value = px[c] as f32 / 255.0;
                out[c * plane + idx] = (value - IMAGENET_MEAN[c]) / IMAGENET_STD[c];
            }
        }
    }
    out
}

/// Extract text boxes from a DBNet probability map.
///
/// 8-connected components of pixels with `prob > thresh`; a component is kept
/// when its mean probability is `>= box_thresh`. The component bounding box is
/// unclipped by `area * unclip_ratio / perimeter`, clamped to the map, and
/// tiny boxes (< 3 px side or < 16 px² area) are dropped. Result is sorted
/// top-to-bottom, left-to-right.
pub(crate) fn boxes_from_prob(
    prob: &[f32],
    w: usize,
    h: usize,
    thresh: f32,
    box_thresh: f32,
    unclip_ratio: f32,
) -> Vec<DetBox> {
    if w == 0 || h == 0 || prob.len() < w * h {
        return Vec::new();
    }
    let mut visited = vec![false; w * h];
    let mut stack: Vec<usize> = Vec::new();
    let mut boxes = Vec::new();

    for start in 0..w * h {
        if visited[start] || prob[start].is_nan() || prob[start] <= thresh {
            continue;
        }
        visited[start] = true;
        stack.clear();
        stack.push(start);

        let mut min_x = usize::MAX;
        let mut max_x = 0usize;
        let mut min_y = usize::MAX;
        let mut max_y = 0usize;
        let mut sum = 0.0f64;
        let mut count = 0usize;

        while let Some(idx) = stack.pop() {
            let x = idx % w;
            let y = idx / w;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            sum += prob[idx] as f64;
            count += 1;

            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(h - 1);
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            for ny in y0..=y1 {
                for nx in x0..=x1 {
                    let nidx = ny * w + nx;
                    if !visited[nidx] && prob[nidx] > thresh {
                        visited[nidx] = true;
                        stack.push(nidx);
                    }
                }
            }
        }

        let score = (sum / count as f64) as f32;
        if score < box_thresh {
            continue;
        }
        let bw = (max_x - min_x + 1) as f32;
        let bh = (max_y - min_y + 1) as f32;
        if bw < 3.0 || bh < 3.0 || bw * bh < 16.0 {
            continue;
        }
        let distance = bw * bh * unclip_ratio / (2.0 * (bw + bh));
        let x0 = (min_x as f32 - distance).max(0.0);
        let y0 = (min_y as f32 - distance).max(0.0);
        let x1 = (max_x as f32 + 1.0 + distance).min(w as f32);
        let y1 = (max_y as f32 + 1.0 + distance).min(h as f32);
        if x1 - x0 < 3.0 || y1 - y0 < 3.0 || (x1 - x0) * (y1 - y0) < 16.0 {
            continue;
        }
        boxes.push(DetBox {
            x0,
            y0,
            x1,
            y1,
            score,
        });
    }

    boxes.sort_by(|a, b| a.y0.total_cmp(&b.y0).then_with(|| a.x0.total_cmp(&b.x0)));
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_boxes(prob: &[f32], w: usize, h: usize) -> Vec<DetBox> {
        boxes_from_prob(prob, w, h, 0.3, 0.6, 1.5)
    }

    #[test]
    fn boxes_from_prob_extracts_sorted_unclipped_boxes() {
        let (w, h) = (64usize, 48usize);
        let mut prob = vec![0.0f32; w * h];
        // Two horizontal bars: lower-left and upper-right.
        for y in 30..34 {
            for x in 4..24 {
                prob[y * w + x] = 0.9;
            }
        }
        for y in 6..10 {
            for x in 30..56 {
                prob[y * w + x] = 0.9;
            }
        }
        let boxes = map_boxes(&prob, w, h);
        assert_eq!(boxes.len(), 2);
        // Sorted top-to-bottom: upper-right bar first.
        assert!(boxes[0].y0 < boxes[1].y0);
        assert!(boxes[0].x0 < 30.0 && boxes[0].x1 > 56.0);
        // Unclip expands by area * 1.5 / perimeter: 20*4*1.5/(2*24) = 2.5.
        assert!((boxes[1].x0 - 1.5).abs() < 1e-3, "{:?}", boxes[1]);
        assert!((boxes[1].y0 - 27.5).abs() < 1e-3, "{:?}", boxes[1]);
        assert!((boxes[1].x1 - 26.5).abs() < 1e-3, "{:?}", boxes[1]);
        assert!((boxes[1].y1 - 36.5).abs() < 1e-3, "{:?}", boxes[1]);
        assert!((boxes[0].score - 0.9).abs() < 1e-4);
    }

    #[test]
    fn boxes_from_prob_filters_low_score_and_tiny_components() {
        let (w, h) = (32usize, 32usize);
        let mut prob = vec![0.0f32; w * h];
        // Faint 12x4 component: mean 0.4 < 0.6 box threshold.
        for y in 2..6 {
            for x in 2..14 {
                prob[y * w + x] = 0.4;
            }
        }
        // Tiny 2x6 component: side < 3 px.
        for y in 20..26 {
            for x in 3..5 {
                prob[y * w + x] = 0.95;
            }
        }
        assert!(map_boxes(&prob, w, h).is_empty());
    }

    // ---- tiling / multi-scale pure helpers (Task 3) ----

    #[test]
    fn tile_grid_two_by_two_60_overlap_covers_image_with_overlap() {
        let tiles = tile_grid(1000, 800, 2, 0.6);
        assert_eq!(tiles.len(), 4);
        // 2 tiles with 60% overlap: tile = side / (1 + 0.4).
        let expected_w = 1000.0 / 1.4;
        let expected_h = 800.0 / 1.4;
        for tile in &tiles {
            assert!((tile.width() as f32 - expected_w).abs() <= 1.5, "{tile:?}");
            assert!((tile.height() as f32 - expected_h).abs() <= 1.5, "{tile:?}");
            assert!(tile.x0 < tile.x1 && tile.y0 < tile.y1);
            assert!(tile.x1 <= 1000 && tile.y1 <= 800);
        }
        // Tiles cover the full image: top-left, top-right, bottom-left, bottom-right.
        assert!(tiles.iter().any(|t| (t.x0, t.y0) == (0, 0)));
        assert!(tiles.iter().any(|t| t.x1 == 1000 && t.y0 == 0));
        assert!(tiles.iter().any(|t| t.x0 == 0 && t.y1 == 800));
        assert!(tiles.iter().any(|t| t.x1 == 1000 && t.y1 == 800));
        // Horizontal overlap between the two columns is >= 60% of tile width.
        let left = tiles
            .iter()
            .filter(|t| t.x0 == 0)
            .max_by_key(|t| t.x1)
            .unwrap();
        let right = tiles
            .iter()
            .filter(|t| t.x1 == 1000)
            .min_by_key(|t| t.x0)
            .unwrap();
        let overlap = left.x1.min(right.x1).saturating_sub(left.x0.max(right.x0));
        assert!(
            overlap as f32 >= 0.59 * left.width() as f32,
            "overlap {overlap} vs tile {}",
            left.width()
        );
    }

    #[test]
    fn tile_grid_handles_degenerate_inputs_and_caps_tiles() {
        assert!(tile_grid(0, 100, 2, 0.6).is_empty());
        assert!(tile_grid(100, 0, 2, 0.6).is_empty());
        assert!(tile_grid(100, 100, 0, 0.6).is_empty());
        // Single grid = whole image.
        assert_eq!(
            tile_grid(100, 80, 1, 0.6),
            vec![TileRect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 80
            }]
        );
        // Overlap is clamped to a sane range and tile count is capped.
        let capped = tile_grid(640, 480, 5, 0.6);
        assert!(capped.len() <= DET_MAX_TILES, "{} tiles", capped.len());
        assert!(!tile_grid(31, 17, 2, 2.0).is_empty());
        for t in tile_grid(31, 17, 2, -1.0) {
            assert!(t.x0 < t.x1 && t.x1 <= 31 && t.y0 < t.y1 && t.y1 <= 17);
        }
    }

    #[test]
    fn det_input_dims_rounds_to_multiples_of_32_and_upscales_only_when_allowed() {
        assert_eq!(
            det_input_dims_with(2000, 1000, DET_MAX_SIDE, false),
            (960, 480)
        );
        assert_eq!(det_input_dims_with(2000, 1000, 960.0, false), (960, 480));
        // Small images keep legacy behaviour (no upscale) for the full pass...
        assert_eq!(
            det_input_dims_with(300, 200, DET_MAX_SIDE, false),
            (288, 192)
        );
        // ...but tile passes may upscale up to the long-side cap.
        assert_eq!(det_input_dims_with(300, 200, 960.0, true), (960, 640));
        for (w, h) in [(1, 1), (33, 17), (1000, 10), (17, 1000), (4000, 4000)] {
            for upscale in [false, true] {
                let (rw, rh) = det_input_dims_with(w, h, 960.0, upscale);
                assert!(rw >= 32 && rh >= 32, "{w}x{h} up={upscale} -> {rw}x{rh}");
                assert_eq!(rw % 32, 0, "{w}x{h} -> {rw}x{rh}");
                assert_eq!(rh % 32, 0, "{w}x{h} -> {rw}x{rh}");
                assert!(rw.max(rh) <= 960);
            }
        }
    }

    #[test]
    fn is_clipped_by_tile_detects_interior_edges_only() {
        let centre = TileRect {
            x0: 300,
            y0: 200,
            x1: 900,
            y1: 600,
        };
        let box_ = |x0, y0, x1, y1| DetBox {
            x0,
            y0,
            x1,
            y1,
            score: 0.9,
        };
        // Touching any interior tile boundary is clipped.
        assert!(is_clipped_by_tile(
            &box_(300.2, 300.0, 600.0, 330.0),
            centre,
            1000,
            700,
            1.5
        ));
        assert!(is_clipped_by_tile(
            &box_(400.0, 200.5, 700.0, 230.0),
            centre,
            1000,
            700,
            1.5
        ));
        assert!(is_clipped_by_tile(
            &box_(500.0, 300.0, 899.5, 330.0),
            centre,
            1000,
            700,
            1.5
        ));
        assert!(is_clipped_by_tile(
            &box_(500.0, 400.0, 700.0, 599.5),
            centre,
            1000,
            700,
            1.5
        ));
        // A box comfortably inside the tile is not clipped.
        assert!(!is_clipped_by_tile(
            &box_(305.0, 300.0, 700.0, 330.0),
            centre,
            1000,
            700,
            1.5
        ));
        // Page borders are not interior edges: the outer edge of a corner tile
        // is allowed to touch x=0 / y=0 / x=w / y=h.
        let left = TileRect {
            x0: 0,
            y0: 0,
            x1: 600,
            y1: 600,
        };
        assert!(!is_clipped_by_tile(
            &box_(0.0, 100.0, 500.0, 130.0),
            left,
            1000,
            600,
            1.5
        ));
        assert!(is_clipped_by_tile(
            &box_(100.0, 100.0, 599.5, 130.0),
            left,
            1000,
            600,
            1.5
        ));
    }

    fn b(x0: f32, y0: f32, x1: f32, y1: f32, score: f32) -> DetBox {
        DetBox {
            x0,
            y0,
            x1,
            y1,
            score,
        }
    }

    #[test]
    fn merge_det_boxes_dedupes_by_iou_and_containment_and_adds_new() {
        let primary = vec![
            b(10.0, 10.0, 110.0, 30.0, 0.9),
            b(10.0, 60.0, 110.0, 80.0, 0.8),
        ];
        let extra = vec![
            // Shifted duplicate of the first primary box (high IoU).
            b(12.0, 11.0, 112.0, 31.0, 0.85),
            // Small box contained in the first primary box.
            b(20.0, 15.0, 60.0, 25.0, 0.95),
            // A genuinely new line detected only by the tile pass.
            b(12.0, 110.0, 112.0, 130.0, 0.7),
            // Duplicate of the new line coming from an overlapping tile.
            b(13.0, 111.0, 113.0, 131.0, 0.75),
        ];
        let merged = merge_det_boxes(
            &primary,
            &extra,
            DET_DEDUPE_IOU,
            DET_DEDUPE_CONTAINMENT,
            100,
        );
        assert_eq!(merged.len(), 3, "{merged:?}");
        // Primary boxes are preserved verbatim.
        assert!(merged.iter().any(|m| *m == primary[0]));
        assert!(merged.iter().any(|m| *m == primary[1]));
        // Sorted top-to-bottom, left-to-right.
        assert!(merged
            .windows(2)
            .all(|w| { (w[0].y0, w[0].x0) <= (w[1].y0, w[1].x0) }));
        // The kept extra is the higher-scoring member of the duplicate pair.
        let added: Vec<_> = merged.iter().filter(|m| !primary.contains(m)).collect();
        assert_eq!(added.len(), 1);
        assert!((added[0].score - 0.75).abs() < 1e-6, "{:?}", added[0]);
    }

    #[test]
    fn merge_det_boxes_caps_total_and_keeps_best_scores() {
        let primary: Vec<DetBox> = (0..4)
            .map(|i| {
                b(
                    0.0,
                    i as f32 * 20.0,
                    50.0,
                    i as f32 * 20.0 + 10.0,
                    0.5 + 0.01 * i as f32,
                )
            })
            .collect();
        let extra = vec![
            b(60.0, 0.0, 110.0, 10.0, 0.99),
            b(60.0, 20.0, 110.0, 30.0, 0.98),
        ];
        let merged = merge_det_boxes(&primary, &extra, 0.45, 0.7, 3);
        assert_eq!(merged.len(), 3);
        assert!(merged.iter().all(|m| m.score >= 0.52));
        assert!(merged.iter().any(|m| (m.score - 0.99).abs() < 1e-6));
        // Degenerate inputs never panic.
        assert!(merge_det_boxes(&[], &[], 0.45, 0.7, 0).is_empty());
        assert!(merge_det_boxes(&[], &[], 0.45, 0.7, 10).is_empty());
        let zero = merge_det_boxes(
            &[b(f32::NAN, 0.0, 1.0, 1.0, 0.5)],
            &[b(0.0, 0.0, 0.0, 0.0, 0.5)],
            0.45,
            0.7,
            10,
        );
        assert!(!zero.iter().any(|m| m.x0.is_nan()));
    }

    #[test]
    fn estimate_text_bands_and_retry_trigger_on_dense_pages() {
        // White page with 12 separate dark text bands.
        let mut img = RgbImage::from_pixel(600, 400, image::Rgb([255, 255, 255]));
        for band in 0..12u32 {
            let y0 = 20 + band * 30;
            for y in y0..y0 + 8 {
                for x in 40..560 {
                    img.put_pixel(x, y, image::Rgb([20, 20, 20]));
                }
            }
        }
        let bands = estimate_text_bands(&img);
        assert!((10..=14).contains(&bands), "bands={bands}");
        // No boxes on a dense page -> tiled retry.
        assert!(should_retry_tiled(&img, 0));
        // Far fewer boxes than text bands -> tiled retry.
        assert!(should_retry_tiled(&img, 3));
        // Detection already found (nearly) every line -> no tiling.
        assert!(!should_retry_tiled(&img, 12));
        // Blank page: nothing to detect, no extra passes.
        let blank = RgbImage::from_pixel(600, 400, image::Rgb([255, 255, 255]));
        assert_eq!(estimate_text_bands(&blank), 0);
        assert!(!should_retry_tiled(&blank, 0));
        // Tiny images are left alone.
        let tiny = RgbImage::from_pixel(40, 30, image::Rgb([0, 0, 0]));
        assert!(!should_retry_tiled(&tiny, 0));
    }

    #[test]
    fn boxes_from_prob_keeps_diagonal_8_connected_component() {
        let (w, h) = (32usize, 32usize);
        let mut prob = vec![0.0f32; w * h];
        // Diagonal stroke of single pixels (8-connected, not 4-connected).
        for i in 0..12 {
            prob[(4 + i) * w + (4 + i)] = 0.9;
        }
        let boxes = map_boxes(&prob, w, h);
        assert_eq!(boxes.len(), 1);
        assert!(boxes[0].width() > 15.0 && boxes[0].height() > 15.0);
    }
}
