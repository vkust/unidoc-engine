//! Text-line orientation classifier (0° / 180°).
//!
//! Each detected crop is resized to height 48 while preserving the aspect
//! ratio (width capped at 192, padded with zeros on the right), normalized
//! with `(x / 255 - 0.5) / 0.5` and fed to the PP-OCR text-line classifier.
//! When the 180° class wins with probability above 0.9 the crop is rotated
//! by 180° before recognition.

use std::sync::Mutex;

use image::imageops::{self, FilterType};
use image::RgbImage;
use ort::session::Session;
use ort::value::ValueType;

use crate::ocr::run_f32;
use crate::OcrError;

const CLS_HEIGHT: u32 = 48;
const CLS_WIDTH: u32 = 192;
/// Probability above which a 180° classification flips the crop.
const CLS_FLIP_THRESHOLD: f32 = 0.9;

/// Text-line orientation classifier wrapping a reusable session.
#[derive(Debug)]
pub(crate) struct Classifier {
    session: Mutex<Session>,
    height: u32,
    width: u32,
}

impl Classifier {
    pub fn new(session: Session) -> Result<Self, OcrError> {
        if session.inputs().len() != 1 || session.outputs().is_empty() {
            return Err(OcrError::Model(
                "classifier model must have exactly one input and at least one output".into(),
            ));
        }
        // The PP-OCRv4 classifier expects 48×192, the PP-OCRv5 textline
        // classifier expects 80×160; take the static H×W from the model.
        let (height, width) = match session.inputs()[0].dtype() {
            ValueType::Tensor { shape, .. }
                if shape.len() == 4
                    && (shape[1] == 3 || shape[1] < 0)
                    && shape[2] > 0
                    && shape[3] > 0 =>
            {
                (shape[2] as u32, shape[3] as u32)
            }
            ValueType::Tensor { shape, .. }
                if shape.len() == 4 && (shape[1] == 3 || shape[1] < 0) =>
            {
                (CLS_HEIGHT, CLS_WIDTH)
            }
            other => {
                return Err(OcrError::Model(format!(
                    "classifier model: expected NCHW image input, got {other:?}"
                )));
            }
        };
        Ok(Self {
            session: Mutex::new(session),
            height,
            width,
        })
    }

    /// Raw 0°/180° line classification: `(is_180, probability)`.
    pub fn classify_180(&self, crop: &RgbImage) -> Result<(bool, f32), OcrError> {
        let (w, h) = crop.dimensions();
        if w == 0 || h == 0 {
            return Ok((false, 0.0));
        }
        let input = cls_input(crop, self.height, self.width);
        let (shape, data) = run_f32(
            &self.session,
            [1, 3, self.height as usize, self.width as usize],
            input,
        )?;
        if data.len() < 2 {
            return Err(OcrError::Inference(format!(
                "classifier output shape {shape:?} has fewer than two classes"
            )));
        }
        let d0 = data[0];
        let d1 = data[1];
        if !d0.is_finite() || !d1.is_finite() {
            return Err(OcrError::Inference(
                "classifier returned non-finite values".into(),
            ));
        }
        let (p0, p1) = if d0 >= 0.0 && d1 >= 0.0 && ((d0 + d1) - 1.0).abs() < 0.05 {
            (d0, d1)
        } else {
            let m = d0.max(d1);
            let e0 = (d0 - m).exp();
            let e1 = (d1 - m).exp();
            (e0 / (e0 + e1), e1 / (e0 + e1))
        };
        if p1 > p0 {
            Ok((true, p1))
        } else {
            Ok((false, p0))
        }
    }

    /// Whether the crop should be rotated by 180° before recognition.
    ///
    /// Requires the 180° class to win with probability above 0.9, so a
    /// low-confidence guess does not corrupt an otherwise upright line.
    pub fn needs_rotate_180(&self, crop: &RgbImage) -> Result<bool, OcrError> {
        let (is_180, prob) = self.classify_180(crop)?;
        Ok(is_180 && prob > CLS_FLIP_THRESHOLD)
    }
}

/// Build the 3×H×W normalized tensor for a crop.
fn cls_input(crop: &RgbImage, height: u32, width: u32) -> Vec<f32> {
    let (w, h) = crop.dimensions();
    let ratio = w as f32 / h as f32;
    let resized_w = ((height as f32 * ratio).ceil() as u32).clamp(1, width);
    let resized = imageops::resize(crop, resized_w, height, FilterType::Triangle);
    let plane = width as usize * height as usize;
    let mut out = vec![0.0f32; 3 * plane];
    for y in 0..height {
        for x in 0..resized_w {
            let px = resized.get_pixel(x, y);
            let idx = y as usize * width as usize + x as usize;
            for c in 0..3 {
                out[c * plane + idx] = (px[c] as f32 / 255.0 - 0.5) / 0.5;
            }
        }
    }
    out
}
