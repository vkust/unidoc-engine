//! ONNX PP-OCR pipeline: orientation detection, text detection, line
//! orientation classification, multi-recognizer recognition and coordinate
//! mapping back to the input image pixels.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use image::imageops::{self, FilterType};
use image::RgbImage;
use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use unidoc_model::BBox;

use crate::classify::Classifier;
use crate::detect::{DetBox, Detector};
use crate::models::{load_and_verify, read_dict_lines};
use crate::recognize::Recognizer;
use crate::OcrError;

/// Long side of the thumbnail used to estimate page orientation.
const ORIENTATION_THUMB_SIDE: u32 = 640;
/// Maximum page orientation correction, in degrees clockwise.
const ROTATIONS: [u32; 4] = [0, 90, 180, 270];

/// One recognized text line, in pixel coordinates of the input image
/// (top-left origin).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    /// Recognized text, trimmed of surrounding whitespace.
    pub text: String,
    /// Axis-aligned bounding box `[x0, y0, x1, y1]` in input pixels.
    pub bbox: BBox,
    /// Quadrilateral corners in input pixels, clockwise from top-left of the
    /// upright (de-rotated) text line.
    pub quad: [[f64; 2]; 4],
    /// Page rotation in degrees (0/90/180/270 clockwise) applied to make the
    /// text horizontal for recognition.
    pub angle: f32,
    /// Mean CTC confidence in `[0, 1]`.
    pub confidence: f32,
}

/// Loaded PP-OCR engine (detector, classifier and recognizers).
#[derive(Debug)]
pub struct OcrEngine {
    det: Detector,
    cls: Classifier,
    recognizers: Vec<Recognizer>,
}

fn environment() -> Result<&'static Environment, OcrError> {
    static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        ort::init()
            .with_name("unidoc-ocr")
            .build()
            .map_err(|err| err.to_string())
    })
    .as_ref()
    .map_err(|err| OcrError::Model(format!("cannot initialize ONNX Runtime: {err}")))
}

fn build_session(env: &Environment, path: &Path) -> Result<Session, OcrError> {
    let builder = Session::builder(env)
        .map_err(|err| OcrError::Model(format!("cannot create ONNX Runtime session: {err}")))?;
    let builder = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|err| OcrError::Model(format!("cannot configure ONNX Runtime session: {err}")))?;
    let mut builder = builder
        .with_intra_threads(4)
        .map_err(|err| OcrError::Model(format!("cannot configure ONNX Runtime threads: {err}")))?;
    builder
        .commit_from_file(path)
        .map_err(|err| OcrError::Model(format!("cannot load ONNX model {}: {err}", path.display())))
}

/// Run a single-input f32 NCHW tensor through a session and return the first
/// output as `(shape, data)`.
pub(crate) fn run_f32(
    session: &Mutex<Session>,
    dims: [usize; 4],
    input: Vec<f32>,
) -> Result<(Vec<i64>, Vec<f32>), OcrError> {
    let tensor = Tensor::from_array((dims, input))
        .map_err(|err| OcrError::Inference(format!("cannot build input tensor: {err}")))?;
    let mut guard = session
        .lock()
        .map_err(|_| OcrError::Inference("OCR session lock poisoned".into()))?;
    let outputs = guard
        .run(ort::inputs![tensor])
        .map_err(|err| OcrError::Inference(format!("ONNX Runtime inference failed: {err}")))?;
    if outputs.len() == 0 {
        return Err(OcrError::Inference("model returned no outputs".into()));
    }
    let (shape, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|err| OcrError::Inference(format!("cannot extract output tensor: {err}")))?;
    let shape: Vec<i64> = shape.iter().copied().collect();
    Ok((shape, data.to_vec()))
}

impl OcrEngine {
    /// Load and validate all models listed in `<models_dir>/manifest.json`.
    pub fn load(models_dir: &Path) -> Result<OcrEngine, OcrError> {
        let (manifest, paths) = load_and_verify(models_dir)?;

        let mut dets = Vec::new();
        let mut clss = Vec::new();
        let mut recs = Vec::new();
        let mut dict_paths: Vec<(String, PathBuf)> = Vec::new();
        for (spec, path) in manifest.models.iter().zip(paths.iter()) {
            match spec.kind.as_str() {
                "det" => dets.push((spec, path)),
                "cls" => clss.push((spec, path)),
                "rec" => recs.push((spec, path)),
                "dict" => dict_paths.push((spec.file.clone(), path.clone())),
                other => {
                    return Err(OcrError::Model(format!(
                        "{}: unknown model kind {other:?} in manifest",
                        spec.name
                    )));
                }
            }
        }
        if dets.len() != 1 {
            return Err(OcrError::Model(format!(
                "manifest must list exactly one det model, found {}",
                dets.len()
            )));
        }
        if clss.len() != 1 {
            return Err(OcrError::Model(format!(
                "manifest must list exactly one cls model, found {}",
                clss.len()
            )));
        }
        if recs.is_empty() {
            return Err(OcrError::Model(
                "manifest must list at least one rec model".into(),
            ));
        }

        let env = environment()?;
        let det = Detector::new(build_session(env, dets[0].1)?)?;
        let cls = Classifier::new(build_session(env, clss[0].1)?)?;

        let mut recognizers = Vec::with_capacity(recs.len());
        for (spec, path) in recs {
            let dict_file = spec.dict.as_deref().ok_or_else(|| {
                OcrError::Model(format!("recognizer {} has no dict entry", spec.name))
            })?;
            let dict_path = dict_paths
                .iter()
                .find(|(file, _)| file == dict_file)
                .map(|(_, path)| path)
                .ok_or_else(|| {
                    OcrError::Model(format!(
                        "recognizer {}: dictionary {dict_file} is not listed as kind=dict in manifest",
                        spec.name
                    ))
                })?;
            let dict_lines = read_dict_lines(dict_path)?;
            let session = build_session(env, path)?;
            recognizers.push(Recognizer::new(spec.name.clone(), session, dict_lines)?);
        }

        Ok(OcrEngine {
            det,
            cls,
            recognizers,
        })
    }

    /// Recognize all text lines in an RGB8 image.
    ///
    /// The page orientation is estimated first (0/90/180/270 degrees) so
    /// rotated scans and photos are handled; returned boxes and quads are in
    /// pixels of `image` (top-left origin). Blank or punctuation-only results
    /// are dropped; an image without text yields an empty vector.
    pub fn lines(&self, image: &RgbImage) -> Result<Vec<OcrLine>, OcrError> {
        let (orig_w, orig_h) = image.dimensions();
        if orig_w == 0 || orig_h == 0 {
            return Ok(Vec::new());
        }

        // Step 1: estimate the page orientation axis from a ~640 px thumbnail.
        // Rotations 180° and 270° produce the same horizontal-box counts as
        // 0° and 90° up to detection noise, so they only vote for the same
        // axis; the 0°/180° ambiguity is resolved below with the line
        // classifier on full-resolution boxes.
        let thumb = downscale_to_long_side(image, ORIENTATION_THUMB_SIDE);
        let mut counts = [0usize; ROTATIONS.len()];
        for (index, candidate_rot) in ROTATIONS.iter().enumerate() {
            let candidate = rotate_image(&thumb, *candidate_rot);
            let boxes = self.det.detect(&candidate)?;
            counts[index] = boxes
                .iter()
                .filter(|b| b.score >= 0.5 && b.height() > 0.0 && b.width() >= 1.5 * b.height())
                .count();
        }
        let axis0 = counts[0].max(counts[2]);
        let axis90 = counts[1].max(counts[3]);
        if axis0 == 0 && axis90 == 0 {
            return Ok(Vec::new());
        }
        let base_rot = if axis0 >= axis90 { 0u32 } else { 90u32 };

        // Step 2: detect text boxes on the upright image, then use the 0°/180°
        // classifier on the largest full-resolution boxes to decide whether
        // the page itself is upside down relative to `base_rot`.
        let mut rot = base_rot;
        let mut upright = rotate_image(image, rot);
        let mut boxes = self.det.detect(&upright)?;
        if boxes.is_empty() {
            return Ok(Vec::new());
        }
        let (up_w, up_h) = upright.dimensions();
        let mut sample: Vec<DetBox> = boxes
            .iter()
            .copied()
            .filter(|b| b.width() >= 24.0 && b.height() >= 10.0 && b.width() >= 1.5 * b.height())
            .collect();
        sample.sort_by(|a, b| (b.width() * b.height()).total_cmp(&(a.width() * a.height())));
        let mut checked = 0usize;
        let mut flipped = 0usize;
        for b in sample.iter().take(3) {
            let Some(crop) = crop_box(&upright, *b, up_w, up_h) else {
                continue;
            };
            checked += 1;
            let (is_180, _) = self.cls.classify_180(&crop)?;
            if is_180 {
                flipped += 1;
            }
        }
        if checked > 0 && flipped * 2 > checked {
            rot = (base_rot + 180) % 360;
            upright = rotate_image(image, rot);
            boxes = self.det.detect(&upright)?;
            if boxes.is_empty() {
                return Ok(Vec::new());
            }
        }
        let (up_w, up_h) = upright.dimensions();

        let mut lines = Vec::new();
        for b in boxes {
            let x0 = b.x0.clamp(0.0, up_w as f32);
            let y0 = b.y0.clamp(0.0, up_h as f32);
            let x1 = b.x1.clamp(0.0, up_w as f32);
            let y1 = b.y1.clamp(0.0, up_h as f32);
            if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
                continue;
            }

            // Step 3: crop with a 2% padding, fix 180° line orientation.
            let Some(mut crop) = crop_box(&upright, b, up_w, up_h) else {
                continue;
            };
            if self.cls.needs_rotate_180(&crop)? {
                crop = imageops::rotate180(&crop);
            }

            // Step 4: run every recognizer, keep the most confident non-empty
            // alphanumeric result.
            let mut best: Option<(String, f32)> = None;
            for rec in &self.recognizers {
                let (text, conf) = rec.recognize(&crop)?;
                let trimmed = text.trim();
                if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_alphanumeric()) {
                    continue;
                }
                let conf = conf.clamp(0.0, 1.0);
                let better = match &best {
                    None => true,
                    Some((_, best_conf)) => conf > *best_conf,
                };
                if better {
                    best = Some((trimmed.to_string(), conf));
                }
            }
            let Some((text, confidence)) = best else {
                continue;
            };

            // Step 5: map the box back to input pixels through the inverse
            // page rotation.
            let ow = orig_w as f64;
            let oh = orig_h as f64;
            let quad_u = [
                [x0 as f64, y0 as f64],
                [x1 as f64, y0 as f64],
                [x1 as f64, y1 as f64],
                [x0 as f64, y1 as f64],
            ];
            let quad = quad_u.map(|[u, v]| map_to_input(u, v, rot, ow, oh));
            let mut bx0 = f64::INFINITY;
            let mut by0 = f64::INFINITY;
            let mut bx1 = f64::NEG_INFINITY;
            let mut by1 = f64::NEG_INFINITY;
            for [px, py] in quad {
                bx0 = bx0.min(px);
                by0 = by0.min(py);
                bx1 = bx1.max(px);
                by1 = by1.max(py);
            }
            lines.push(OcrLine {
                text,
                bbox: [bx0, by0, bx1, by1],
                quad,
                angle: rot as f32,
                confidence,
            });
        }
        Ok(lines)
    }
}

/// Clamp a detection box to the image and crop it with 2% padding.
fn crop_box(image: &RgbImage, b: DetBox, up_w: u32, up_h: u32) -> Option<RgbImage> {
    let x0 = b.x0.clamp(0.0, up_w as f32);
    let y0 = b.y0.clamp(0.0, up_h as f32);
    let x1 = b.x1.clamp(0.0, up_w as f32);
    let y1 = b.y1.clamp(0.0, up_h as f32);
    if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
        return None;
    }
    let pad_x = ((x1 - x0) * 0.02).max(1.0);
    let pad_y = ((y1 - y0) * 0.02).max(1.0);
    let cx0 = (x0 - pad_x).floor().max(0.0) as u32;
    let cy0 = (y0 - pad_y).floor().max(0.0) as u32;
    let cx1 = ((x1 + pad_x).ceil() as u32).min(up_w);
    let cy1 = ((y1 + pad_y).ceil() as u32).min(up_h);
    if cx1 <= cx0 || cy1 <= cy0 {
        return None;
    }
    Some(imageops::crop_imm(image, cx0, cy0, cx1 - cx0, cy1 - cy0).to_image())
}

fn downscale_to_long_side(image: &RgbImage, max_side: u32) -> RgbImage {
    let (w, h) = image.dimensions();
    let long = w.max(h);
    if long <= max_side {
        return image.clone();
    }
    let ratio = max_side as f32 / long as f32;
    let tw = ((w as f32 * ratio).round() as u32).max(1);
    let th = ((h as f32 * ratio).round() as u32).max(1);
    imageops::resize(image, tw, th, FilterType::Triangle)
}

fn rotate_image(image: &RgbImage, rot: u32) -> RgbImage {
    match rot % 360 {
        90 => imageops::rotate90(image),
        180 => imageops::rotate180(image),
        270 => imageops::rotate270(image),
        _ => image.clone(),
    }
}

/// Map a point from the upright (rotated) image back to input image pixels.
fn map_to_input(u: f64, v: f64, rot: u32, orig_w: f64, orig_h: f64) -> [f64; 2] {
    match rot % 360 {
        90 => [v, orig_h - u],
        180 => [orig_w - u, orig_h - v],
        270 => [orig_w - v, u],
        _ => [u, v],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point_after_rotation(x: f32, y: f32, w: u32, h: u32, rot: u32) -> (f64, f64) {
        // Forward map of pixel coordinates (continuous) for each clockwise
        // rotation used by `rotate_image`.
        match rot {
            90 => ((h as f32 - y) as f64, x as f64),
            180 => ((w as f32 - x) as f64, (h as f32 - y) as f64),
            270 => (y as f64, (w as f32 - x) as f64),
            _ => (x as f64, y as f64),
        }
    }

    #[test]
    fn inverse_rotation_matches_forward_mapping() {
        let (w, h) = (300u32, 200u32);
        for rot in ROTATIONS {
            let (u, v) = point_after_rotation(42.0, 17.0, w, h, rot);
            let [x, y] = map_to_input(u, v, rot, w as f64, h as f64);
            assert!((x - 42.0).abs() < 1e-6, "rot {rot}: x={x}");
            assert!((y - 17.0).abs() < 1e-6, "rot {rot}: y={y}");
        }
    }

    #[test]
    fn rotate_image_matches_forward_map_corners() {
        // Paint one white pixel and verify `rotate_image` moves it where the
        // forward map says (top-left pixel center is at (0.5, 0.5)).
        let (w, h) = (5u32, 3u32);
        let mut img = RgbImage::new(w, h);
        img.put_pixel(1, 0, image::Rgb([255, 255, 255]));
        for rot in ROTATIONS {
            let rotated = rotate_image(&img, rot);
            let (u, v) = point_after_rotation(1.5, 0.5, w, h, rot);
            let px = (u.floor() as u32).min(rotated.width() - 1);
            let py = (v.floor() as u32).min(rotated.height() - 1);
            assert_eq!(rotated.get_pixel(px, py)[0], 255, "rot {rot}");
        }
    }
}
