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
        let (ow, oh) = image.dimensions();
        if ow == 0 || oh == 0 {
            return Ok(Vec::new());
        }
        let (rw, rh) = det_input_dims(ow, oh);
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
}

/// Compute detector input dimensions: long side <= 960, both multiples of 32.
fn det_input_dims(w: u32, h: u32) -> (u32, u32) {
    let long = w.max(h) as f32;
    let ratio = (DET_MAX_SIDE / long).min(1.0);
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
