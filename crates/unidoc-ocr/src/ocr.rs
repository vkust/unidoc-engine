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
use unidoc_model::{normalize_ocr_line_text, BBox};

use crate::classify::Classifier;
use crate::detect::{should_retry_tiled, DetBox, Detector};
use crate::models::{load_and_verify, read_dict_lines};
use crate::preprocess::{normalize_crop_background, preprocess_for_ocr, ImageTransform};
use crate::recognize::{is_cyrillic_char, Recognizer, REC_HEIGHT};
use crate::OcrError;

/// Long side of the thumbnail used to estimate page orientation.
const ORIENTATION_THUMB_SIDE: u32 = 640;
/// Maximum page orientation correction, in degrees clockwise.
const ROTATIONS: [u32; 4] = [0, 90, 180, 270];
/// Upright recognition below this confidence is retried on the 180°-rotated
/// crop, so genuinely upside-down lines are still read without trusting the
/// line orientation classifier on upright crops.
const LINE_FLIP_RETRY_CONFIDENCE: f32 = 0.5;
/// Margin by which the 180°-rotated result must beat the upright one.
const LINE_FLIP_MARGIN: f32 = 0.1;
/// Primary recognition confidence below which compact fallback recognizers
/// are tried on non-Cyrillic lines (handwriting / unusual scripts).
const FALLBACK_CONFIDENCE: f32 = 0.88;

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
    /// Page rotation in degrees clockwise, relative to the original input
    /// orientation, applied to make the text horizontal for recognition
    /// (0/90/180/270 plus any preprocessing deskew angle).
    pub angle: f32,
    /// Mean CTC confidence in `[0, 1]`.
    pub confidence: f32,
}

/// Options controlling one OCR pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcrOptions {
    /// Run scan preprocessing (shadow normalization, light denoise, deskew,
    /// low-resolution upscaling) before detection. Default `true`.
    pub preprocessing: bool,
}

impl Default for OcrOptions {
    fn default() -> Self {
        Self {
            preprocessing: true,
        }
    }
}

/// Loaded PP-OCR engine (detector, classifier and recognizers).
#[derive(Debug)]
pub struct OcrEngine {
    det: Detector,
    cls: Classifier,
    recognizers: Vec<Recognizer>,
    /// Optional compact recognizers tried only on low-confidence lines.
    fallbacks: Vec<Recognizer>,
}

/// Locate the ONNX Runtime shared library: `ORT_DYLIB_PATH`, or the
/// platform library file next to the executable (packaged layout). With the
/// `load-dynamic` feature ONNX Runtime is loaded on the first OCR call, so
/// digital PDFs never pay the runtime load cost at process start.
fn onnxruntime_library_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("ORT_DYLIB_PATH").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    let name = format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let candidate = exe_dir.join(&name);
    candidate.is_file().then_some(candidate)
}

fn environment() -> Result<&'static Environment, OcrError> {
    static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        let path = onnxruntime_library_path().ok_or_else(|| {
            "ONNX Runtime library not found: place onnxruntime.dll next to the executable or set ORT_DYLIB_PATH"
                .to_string()
        })?;
        ort::init_from(&path)
            .map_err(|err| format!("cannot load ONNX Runtime from {}: {err}", path.display()))?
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
        let mut fallback_recs = Vec::new();
        let mut dict_paths: Vec<(String, PathBuf)> = Vec::new();
        for (spec, path) in manifest.models.iter().zip(paths.iter()) {
            match spec.kind.as_str() {
                "det" => dets.push((spec, path)),
                "cls" => clss.push((spec, path)),
                "rec" => {
                    if spec.role.as_deref() == Some("fallback") {
                        fallback_recs.push((spec, path));
                    } else {
                        recs.push((spec, path));
                    }
                }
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

        let build_recognizer = |spec: &crate::ModelSpec,
                                path: &Path|
         -> Result<Recognizer, OcrError> {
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
            let height = spec.height.unwrap_or(REC_HEIGHT);
            if height == REC_HEIGHT {
                Recognizer::new(spec.name.clone(), session, dict_lines)
            } else {
                Recognizer::with_height(spec.name.clone(), session, dict_lines, height)
            }
        };
        let mut recognizers = Vec::with_capacity(recs.len());
        for (spec, path) in recs {
            recognizers.push(build_recognizer(spec, path)?);
        }
        let mut fallbacks = Vec::with_capacity(fallback_recs.len());
        for (spec, path) in fallback_recs {
            fallbacks.push(build_recognizer(spec, path)?);
        }

        Ok(OcrEngine {
            det,
            cls,
            recognizers,
            fallbacks,
        })
    }

    /// Recognize all text lines in an RGB8 image.
    ///
    /// The page orientation is estimated first (0/90/180/270 degrees) so
    /// rotated scans and photos are handled; returned boxes and quads are in
    /// pixels of `image` (top-left origin). Blank or punctuation-only results
    /// are dropped; an image without text yields an empty vector.
    ///
    /// Uses default [`OcrOptions`] (scan preprocessing enabled); see
    /// [`Self::lines_with_options`] to disable preprocessing.
    pub fn lines(&self, image: &RgbImage) -> Result<Vec<OcrLine>, OcrError> {
        self.lines_with_options(image, &OcrOptions::default())
    }

    /// Recognize all text lines in an RGB8 image with explicit options.
    ///
    /// With `options.preprocessing == true` the image first goes through
    /// [`crate::preprocess_scan`]; detection and recognition run on the
    /// processed image and every returned `bbox`/`quad` is mapped back to
    /// pixels of `image`, with `angle` reported relative to the original
    /// orientation. The input image is never mutated (callers keep it for
    /// style extraction). With preprocessing disabled the raw image is
    /// recognized directly.
    pub fn lines_with_options(
        &self,
        image: &RgbImage,
        options: &OcrOptions,
    ) -> Result<Vec<OcrLine>, OcrError> {
        let (orig_w, orig_h) = image.dimensions();
        if orig_w == 0 || orig_h == 0 {
            return Ok(Vec::new());
        }
        if options.preprocessing {
            let prepared = preprocess_for_ocr(image);
            // `recognize_lines` reads the processed image; on the clean fast
            // path this borrows `image` without cloning it.
            self.recognize_lines(&prepared.image, &prepared.to_original)
        } else {
            let identity = ImageTransform::identity(orig_w, orig_h);
            self.recognize_lines(image, &identity)
        }
    }

    fn recognize_lines(
        &self,
        image: &RgbImage,
        to_original: &ImageTransform,
    ) -> Result<Vec<OcrLine>, OcrError> {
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

        // Step 2: detect text boxes on the image, then decide whether the page
        // is upside down relative to `base_rot` by recognizing a few sampled
        // boxes in both orientations. The PP-OCR 0°/180° classifier
        // confidently misclassifies long Cyrillic lines as upside down, so it
        // is only a last-resort fallback when recognition yields no usable
        // text in either orientation.
        let mut rot = base_rot;
        let mut upright = rotate_image(image, rot);
        let mut boxes = self.detect_upright(&upright)?;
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
        let mut upright_total = 0.0f32;
        let mut rotated_total = 0.0f32;
        let mut rotated_votes = 0usize;
        let mut checked = 0usize;
        for b in sample.iter().take(5) {
            let Some(crop) = crop_box(&upright, *b, up_w, up_h) else {
                continue;
            };
            let candidate = self.recognize_candidates(&crop)?;
            let rotated_crop = imageops::rotate180(&crop);
            let rotated_candidate = self.recognize_candidates(&rotated_crop)?;
            let upright_quality = candidate_quality(candidate.as_ref());
            let rotated_quality = candidate_quality(rotated_candidate.as_ref());
            upright_total += upright_quality;
            rotated_total += rotated_quality;
            checked += 1;
            if rotated_quality > upright_quality + 0.15 {
                rotated_votes += 1;
            }
        }
        let mut flip = recognition_page_flip(checked, rotated_votes, upright_total, rotated_total);
        if checked >= 3 && upright_total < 0.15 && rotated_total < 0.15 {
            // Recognition has no useful opinion (for example a blank or
            // decorative page); fall back to the orientation classifier.
            let mut classifier_votes = 0usize;
            let mut classifier_checked = 0usize;
            for b in sample.iter().take(3) {
                let Some(crop) = crop_box(&upright, *b, up_w, up_h) else {
                    continue;
                };
                classifier_checked += 1;
                let (is_180, _) = self.cls.classify_180(&crop)?;
                if is_180 {
                    classifier_votes += 1;
                }
            }
            flip = classifier_page_flip(classifier_votes, classifier_checked);
        }
        if flip {
            rot = (base_rot + 180) % 360;
            upright = rotate_image(image, rot);
            boxes = self.detect_upright(&upright)?;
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

            // Step 3: crop with a 2% padding.
            let Some(crop) = crop_box(&upright, b, up_w, up_h) else {
                continue;
            };

            // Step 4: run every recognizer and pick the most plausible result.
            // The line orientation classifier is not used per line: long
            // Cyrillic lines are often misclassified as upside down and then
            // dropped; a low-confidence upright result is retried on the
            // 180°-rotated crop instead.
            let mut best = self.recognize_candidates(&crop)?;
            let mut flipped_crop: Option<RgbImage> = None;
            if best
                .as_ref()
                .is_none_or(|(_, conf)| *conf < LINE_FLIP_RETRY_CONFIDENCE)
            {
                let flipped = imageops::rotate180(&crop);
                let alt = self.recognize_candidates(&flipped)?;
                let prefer_cyrillic = best.as_ref().is_some_and(|(text, _)| has_cyrillic(text))
                    || (!best.as_ref().is_some_and(|(text, _)| has_latin(text))
                        && alt.as_ref().is_some_and(|(text, _)| has_cyrillic(text)));
                let chosen = choose_line_candidate(best.clone(), alt.clone(), prefer_cyrillic);
                if let Some(alt_result) = alt {
                    if chosen.as_ref() == Some(&alt_result) {
                        flipped_crop = Some(flipped);
                    }
                }
                best = chosen;
            }
            // Step 4b: low-confidence non-Cyrillic lines get a second opinion
            // from the compact fallback recognizer(s).
            if !self.fallbacks.is_empty()
                && best
                    .as_ref()
                    .is_none_or(|(text, conf)| *conf < FALLBACK_CONFIDENCE && !has_cyrillic(text))
            {
                let source = flipped_crop.as_ref().unwrap_or(&crop);
                let normalized = normalize_crop_background(source);
                let fallback = self.recognize_fallback(&normalized)?;
                best = select_with_fallback(best, fallback, FALLBACK_CONFIDENCE);
            }
            let Some((raw_text, confidence)) = best else {
                continue;
            };
            let text = normalize_ocr_line_text(&raw_text);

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
            // Map from processed-image pixels back to the original input
            // image (identity on the clean no-op preprocessing path).
            let quad = to_original.map_quad(quad);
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
                angle: to_original.map_angle(rot as f32),
                confidence,
            });
        }
        Ok(lines)
    }

    /// Detect text boxes on an upright processed page, retrying with the
    /// overlapping tile grid when the full pass missed text on a dense page.
    fn detect_upright(&self, upright: &RgbImage) -> Result<Vec<DetBox>, OcrError> {
        let full = self.det.detect(upright)?;
        if should_retry_tiled(upright, full.len()) {
            return self.det.detect_tiled(upright, &full);
        }
        Ok(full)
    }

    /// Run every recognizer on one crop and select the most plausible result.
    fn recognize_candidates(&self, crop: &RgbImage) -> Result<Option<(String, f32)>, OcrError> {
        let mut candidates: Vec<(bool, String, f32)> = Vec::with_capacity(self.recognizers.len());
        for rec in &self.recognizers {
            let (text, confidence) = rec.recognize(crop)?;
            candidates.push((rec.is_cyrillic_primary(), text, confidence.clamp(0.0, 1.0)));
        }
        Ok(select_candidate(&candidates))
    }

    /// Run the compact fallback recognizer(s) on a crop and return the most
    /// plausible valid candidate. Empty when no fallback model is configured.
    fn recognize_fallback(&self, crop: &RgbImage) -> Result<Option<(String, f32)>, OcrError> {
        if self.fallbacks.is_empty() {
            return Ok(None);
        }
        let mut candidates: Vec<(bool, String, f32)> = Vec::with_capacity(self.fallbacks.len());
        for rec in &self.fallbacks {
            let (text, confidence) = rec.recognize(crop)?;
            candidates.push((rec.is_cyrillic_primary(), text, confidence.clamp(0.0, 1.0)));
        }
        Ok(select_candidate(&candidates))
    }
}

/// Decide whether a low-confidence primary recognition should be replaced by
/// the fallback recognizer's output.
///
/// The fallback only applies when the primary confidence is below
/// `threshold`, the primary text is not Cyrillic (the compact fallback model
/// reads Latin script only), and the fallback produced a valid alphanumeric
/// result. Otherwise the primary result is kept unchanged.
fn select_with_fallback(
    primary: Option<(String, f32)>,
    fallback: Option<(String, f32)>,
    threshold: f32,
) -> Option<(String, f32)> {
    let Some(fallback) = fallback.filter(|(text, _)| is_valid_candidate(text)) else {
        return primary;
    };
    match primary {
        None => Some(fallback),
        Some(primary) => {
            if primary.1 < threshold && !has_cyrillic(&primary.0) {
                Some(fallback)
            } else {
                Some(primary)
            }
        }
    }
}

fn has_cyrillic(text: &str) -> bool {
    text.chars().any(is_cyrillic_char)
}

fn has_latin(text: &str) -> bool {
    text.chars().any(|ch| ch.is_ascii_alphabetic())
}

fn text_plausibility_auto(text: &str) -> f32 {
    let cyrillic = text.chars().filter(|&ch| is_cyrillic_char(ch)).count();
    let latin = text.chars().filter(|ch| ch.is_ascii_alphabetic()).count();
    text_plausibility(text, cyrillic >= latin)
}

fn candidate_quality(candidate: Option<&(String, f32)>) -> f32 {
    let Some((text, confidence)) = candidate else {
        return 0.0;
    };
    if !is_valid_candidate(text) {
        return 0.0;
    }
    let plausibility = text_plausibility_auto(text);
    confidence.clamp(0.0, 1.0) * (0.35 + 0.65 * plausibility)
}

/// Page-level 180° flip requires at least three sampled boxes and a 2/3
/// majority; one or two noisy lines must never rotate the whole page.
fn recognition_page_flip(
    checked: usize,
    rotated_votes: usize,
    upright_total: f32,
    rotated_total: f32,
) -> bool {
    checked >= 3 && rotated_votes * 2 > checked && rotated_total > upright_total + 0.30
}

fn classifier_page_flip(classifier_votes: usize, checked: usize) -> bool {
    checked >= 3 && classifier_votes * 2 > checked
}

/// Estimate how much a recognized line looks like real text rather than a
/// rotated-crop/recognizer artifact. Confidence alone is unsafe here: PP-OCR
/// sometimes returns gibberish for a 180°-rotated Cyrillic crop with a higher
/// mean CTC score than the correct upright transcription.
fn text_plausibility(text: &str, prefer_cyrillic: bool) -> f32 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    let mut cyrillic = 0usize;
    let mut latin = 0usize;
    let mut digits = 0usize;
    let mut bad_symbols = 0usize;
    let mut punctuation = 0usize;
    let mut mixed_words = 0usize;
    let mut words = 0usize;
    let mut total_chars = 0usize;
    for word in trimmed.split_whitespace() {
        words += 1;
        let mut word_cyr = 0usize;
        let mut word_lat = 0usize;
        for ch in word.chars() {
            total_chars += 1;
            if is_cyrillic_char(ch) {
                cyrillic += 1;
                word_cyr += 1;
            } else if ch.is_ascii_alphabetic() {
                latin += 1;
                word_lat += 1;
            } else if ch.is_ascii_digit() {
                digits += 1;
            } else if matches!(
                ch,
                '.' | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '«'
                    | '»'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '-'
                    | '–'
                    | '—'
                    | '/'
                    | '%'
                    | '№'
                    | '°'
                    | '+'
                    | '='
            ) {
                punctuation += 1;
            } else if ch.is_whitespace() {
            } else {
                bad_symbols += 1;
            }
        }
        if word_cyr > 0 && word_lat > 0 {
            mixed_words += 1;
        }
    }
    let letters = cyrillic + latin;
    let mut score = if letters == 0 {
        if digits > 0 {
            0.55
        } else {
            0.20
        }
    } else {
        let target = if prefer_cyrillic { cyrillic } else { latin };
        let ratio = target as f32 / letters as f32;
        let mut value = 0.25 + 0.55 * ratio;
        if target < 2 {
            value -= 0.10;
        }
        value
    };
    if words > 0 {
        score -= 0.55 * (mixed_words as f32 / words as f32);
    }
    if total_chars > 0 {
        score -= 0.55 * (bad_symbols as f32 / total_chars as f32);
    }
    if letters > 0 && punctuation as f32 > letters as f32 * 0.6 {
        score -= 0.15;
    }
    score.clamp(0.0, 1.0)
}

/// Decide whether to keep the upright OCR candidate or replace it with the
/// 180°-rotated retry. The flip is accepted only with both a confidence margin
/// and a real plausibility gain (or when the upright text is unusable).
fn choose_line_candidate(
    upright: Option<(String, f32)>,
    flipped: Option<(String, f32)>,
    prefer_cyrillic: bool,
) -> Option<(String, f32)> {
    let upright = upright.filter(|(text, _)| is_valid_candidate(text));
    let flipped = flipped.filter(|(text, _)| is_valid_candidate(text));
    match (upright, flipped) {
        (None, None) => None,
        (None, Some(candidate)) => {
            let plausibility = text_plausibility(&candidate.0, prefer_cyrillic);
            (plausibility >= 0.35).then_some(candidate)
        }
        (Some(candidate), None) => Some(candidate),
        (Some(upright), Some(flipped)) => {
            if upright.1 >= LINE_FLIP_RETRY_CONFIDENCE {
                return Some(upright);
            }
            let upright_score = text_plausibility(&upright.0, prefer_cyrillic);
            let flipped_score = text_plausibility(&flipped.0, prefer_cyrillic);
            let confidence_margin = flipped.1 >= upright.1 + LINE_FLIP_MARGIN;
            let plausible_swap = confidence_margin && flipped_score >= upright_score + 0.15;
            let upright_unusable = upright_score < 0.35
                && flipped_score >= upright_score + 0.25
                && flipped.1 >= upright.1;
            if plausible_swap || upright_unusable {
                Some(flipped)
            } else {
                Some(upright)
            }
        }
    }
}

fn is_valid_candidate(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.chars().any(char::is_alphanumeric)
}

/// Select the most plausible recognizer output for one crop.
///
/// Mean CTC confidence alone is a poor selector between the Cyrillic and
/// Latin models: the Cyrillic model scores Latin/digit crops highly while
/// dropping spaces ("5 828" -> "5828"), and the Latin model reads short
/// Cyrillic words as lookalike Latin text ("Москва" -> "Moc"). Prefer text
/// that contains Cyrillic letters when any recognizer found them, then prefer
/// the recognizer whose dictionary matches the text's script, and only then
/// the highest confidence.
fn select_candidate(candidates: &[(bool, String, f32)]) -> Option<(String, f32)> {
    let mut valid: Vec<&(bool, String, f32)> = candidates
        .iter()
        .filter(|(_, text, _)| is_valid_candidate(text))
        .collect();
    if valid.is_empty() {
        return None;
    }
    let cyrillic_text = valid.iter().any(|(_, text, _)| has_cyrillic(text));
    let matching: Vec<&(bool, String, f32)> = valid
        .iter()
        .copied()
        .filter(|(primary_cyrillic, text, _)| {
            if cyrillic_text {
                has_cyrillic(text) && *primary_cyrillic
            } else {
                !*primary_cyrillic
            }
        })
        .collect();
    if !matching.is_empty() {
        valid = matching;
    } else if cyrillic_text {
        valid.retain(|(_, text, _)| has_cyrillic(text));
    }
    valid
        .into_iter()
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(_, text, confidence)| (text.trim().to_string(), *confidence))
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
    fn select_candidate_prefers_cyrillic_text_over_lookalike_latin() {
        // The Latin recognizer is more confident but reads Cyrillic as "Moc".
        let candidates = vec![
            (true, "Москва".to_string(), 0.804),
            (false, "Moc".to_string(), 0.925),
        ];
        let picked = select_candidate(&candidates).unwrap();
        assert_eq!(picked.0, "Москва");
        // Both recognizers seeing Cyrillic: the Cyrillic model wins.
        let noisy = vec![
            (true, "права человека".to_string(), 0.98),
            (false, "з".to_string(), 0.99),
        ];
        assert_eq!(select_candidate(&noisy).unwrap().0, "права человека");
    }

    #[test]
    fn select_candidate_prefers_latin_model_for_latin_and_digits() {
        // Pure digits: the Latin model keeps the space, the Cyrillic one drops it.
        let digits = vec![
            (true, "5828".to_string(), 0.999),
            (false, "5 828".to_string(), 0.998),
        ];
        assert_eq!(select_candidate(&digits).unwrap().0, "5 828");
        let words = vec![
            (true, "All figures".to_string(), 0.99),
            (false, "All figures".to_string(), 0.98),
        ];
        let picked = select_candidate(&words).unwrap();
        assert_eq!(picked.0, "All figures");
        assert!((picked.1 - 0.98).abs() < 1e-5);
        // Empty and punctuation-only candidates are rejected.
        let garbage = vec![
            (true, "   ".to_string(), 0.99),
            (false, "...".to_string(), 0.95),
        ];
        assert!(select_candidate(&garbage).is_none());
    }

    #[test]
    fn select_with_fallback_prefers_fallback_only_for_low_confidence_latin() {
        let prim = |t: &str, c: f32| Some((t.to_string(), c));
        let fb = Some(("Four score and seven".to_string(), 0.80));
        // Low-confidence Latin primary is replaced by the fallback result.
        let picked = select_with_fallback(prim("Fouer score", 0.70), fb.clone(), 0.88).unwrap();
        assert_eq!(picked.0, "Four score and seven");
        // High-confidence primary wins.
        let picked = select_with_fallback(prim("Four score", 0.97), fb.clone(), 0.88).unwrap();
        assert_eq!(picked.0, "Four score");
        // Cyrillic text is never replaced by a Latin fallback model.
        let picked = select_with_fallback(prim("права человека", 0.60), fb.clone(), 0.88).unwrap();
        assert_eq!(picked.0, "права человека");
        // Empty/None primary accepts the fallback.
        assert_eq!(
            select_with_fallback(None, fb.clone(), 0.88).unwrap().0,
            "Four score and seven"
        );
        // Invalid fallback text (empty/punctuation) keeps the primary result.
        let bad = Some(("...".to_string(), 0.99));
        let picked = select_with_fallback(prim("Fouer score", 0.70), bad, 0.88).unwrap();
        assert_eq!(picked.0, "Fouer score");
        assert!(select_with_fallback(None, None, 0.88).is_none());
    }

    #[test]
    fn plausibility_penalizes_mixed_script_and_symbol_garbage() {
        let good_cyr = text_plausibility("предупреждение коррупционных правонарушений;", true);
        let garbage_cyr = text_plausibility("иинәтноd хнноипd инәж", true);
        assert!(
            good_cyr > garbage_cyr + 0.4,
            "good={good_cyr} garbage={garbage_cyr}"
        );
        let good_short = text_plausibility("коррупции»;", true);
        let bad_short = text_plausibility("«ии^ddo", true);
        assert!(
            good_short > bad_short + 0.4,
            "good={good_short} bad={bad_short}"
        );
    }

    #[test]
    fn page_orientation_requires_three_lines_and_two_thirds_votes() {
        assert!(!recognition_page_flip(1, 1, 0.10, 0.90));
        assert!(!recognition_page_flip(2, 2, 0.10, 0.90));
        assert!(recognition_page_flip(3, 2, 0.20, 0.90));
        assert!(!recognition_page_flip(3, 1, 0.20, 0.90));
        assert!(!recognition_page_flip(5, 2, 0.20, 0.90));
        assert!(!classifier_page_flip(1, 1));
        assert!(!classifier_page_flip(2, 2));
        assert!(classifier_page_flip(2, 3));
        assert!(!classifier_page_flip(1, 2));
    }

    #[test]
    fn candidate_quality_prefers_plausible_text_over_confident_gibberish() {
        let good = candidate_quality(Some(&("коррупции»;".to_string(), 0.70)));
        let garbage = candidate_quality(Some(&("«ии^ddo".to_string(), 0.90)));
        assert!(good > garbage + 0.25, "good={good} garbage={garbage}");
    }

    #[test]
    fn choose_line_candidate_keeps_plausible_upright_over_gibberish_flip() {
        let upright = Some(("коррупции»;".to_string(), 0.42));
        let flipped = Some(("«ии^ddo".to_string(), 0.90));
        let picked = choose_line_candidate(upright, flipped, true).unwrap();
        assert_eq!(picked.0, "коррупции»;");
    }

    #[test]
    fn choose_line_candidate_drops_high_confidence_garbage_without_upright_candidate() {
        let garbage = Some(("«ии^ddo".to_string(), 0.95));
        assert!(choose_line_candidate(None, garbage, true).is_none());
        // A plausible flipped line is still accepted when the upright crop is empty.
        let plausible = Some(("ОБРАЗЕЦ".to_string(), 0.95));
        assert_eq!(
            choose_line_candidate(None, plausible, true).unwrap().0,
            "ОБРАЗЕЦ"
        );
    }

    #[test]
    fn choose_line_candidate_accepts_flip_for_upside_down_line() {
        let upright = Some(("...".to_string(), 0.10));
        let flipped = Some(("ОБРАЗЕЦ".to_string(), 0.92));
        let picked = choose_line_candidate(upright, flipped, true).unwrap();
        assert_eq!(picked.0, "ОБРАЗЕЦ");

        let picked =
            choose_line_candidate(None, Some(("ОБРАЗЕЦ".to_string(), 0.92)), true).unwrap();
        assert_eq!(picked.0, "ОБРАЗЕЦ");
    }

    #[test]
    fn choose_line_candidate_requires_margin_and_plausibility() {
        let upright = Some(("коррупции»;".to_string(), 0.55));
        let flipped = Some(("коррупции»;".to_string(), 0.60));
        let picked = choose_line_candidate(upright, flipped, true).unwrap();
        assert_eq!(picked.0, "коррупции»;");
        // A plausible flip must still beat the upright confidence + margin.
        let low_upright = Some(("коррупции»;".to_string(), 0.40));
        let flip = Some(("предупреждение".to_string(), 0.45));
        let picked = choose_line_candidate(low_upright, flip, true).unwrap();
        assert_eq!(picked.0, "коррупции»;");
    }

    #[test]
    fn normalize_ocr_line_fixes_cyrillic_homoglyphs_and_common_confusions() {
        assert_eq!(
            normalize_ocr_line_text("Дiректор, заместитель директора; 1.1. План в МАOУ СОШ № 1"),
            "Директор, заместитель директора; 1.1. План в МАОУ СОШ № 1"
        );
        assert_eq!(
            normalize_ocr_line_text("реализация в МАOУ СOШ № 1;"),
            "реализация в МАОУ СОШ № 1;"
        );
        assert_eq!(
            normalize_ocr_line_text("Федерального закона от 25.12.2008 № 273-Ф3 «О коррупции»;"),
            "Федерального закона от 25.12.2008 № 273-ФЗ «О коррупции»;"
        );
        assert_eq!(
            normalize_ocr_line_text(
                "постановления Правительства РФ 0 OT 26.02.2010 No 96 «06 экспертизе"
            ),
            "постановления Правительства РФ от 26.02.2010 № 96 «Об экспертизе"
        );
        assert_eq!(
            normalize_ocr_line_text("i • Конституции Российской Федерации;"),
            "• Конституции Российской Федерации;"
        );
        assert_eq!(
            normalize_ocr_line_text("Директор МАОУ СОШ № 1, п. 2020г"),
            "Директор МАОУ СОШ № 1, п. 2020г"
        );
        // Genuine Latin / mixed technical lines must stay untouched.
        assert_eq!(
            normalize_ocr_line_text("PDF-файл report.pdf 2026"),
            "PDF-файл report.pdf 2026"
        );
        assert_eq!(
            normalize_ocr_line_text("Hello world 2026"),
            "Hello world 2026"
        );
    }

    #[test]
    fn tiled_detection_merges_full_boxes_without_duplicates() {
        let Some(dir) = std::env::var_os("UNIDOC_MODELS_DIR").map(PathBuf::from) else {
            eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
            return;
        };
        if !dir.join("manifest.json").exists() {
            eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
            return;
        }
        let engine = OcrEngine::load(&dir).unwrap();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/images/ocr_upright.png");
        let image = image::open(&path).unwrap().to_rgb8();
        let full = engine.det.detect(&image).unwrap();
        assert!(!full.is_empty(), "fixture should contain text lines");
        let merged = engine.det.detect_tiled(&image, &full).unwrap();
        assert!(merged.len() >= full.len());
        assert!(merged.len() <= crate::detect::DET_MAX_BOXES);
        let (w, h) = image.dimensions();
        for b in &merged {
            assert!(b.x0.is_finite() && b.y0.is_finite() && b.x1.is_finite() && b.y1.is_finite());
            assert!(b.y1 > b.y0 && b.x1 > b.x0);
            assert!(
                b.x0 >= -0.5 && b.y0 >= -0.5 && b.x1 <= w as f32 + 0.5 && b.y1 <= h as f32 + 0.5
            );
        }
        // The merged list must not contain near-identical duplicates from the
        // full pass and the overlapping tiles.
        for (i, a) in merged.iter().enumerate() {
            for b in &merged[i + 1..] {
                let inter_w = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
                let inter_h = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
                let inter = inter_w * inter_h;
                let union = a.width() * a.height() + b.width() * b.height() - inter;
                let iou = if union > 0.0 { inter / union } else { 0.0 };
                assert!(iou < 0.9, "duplicate boxes after merge: {a:?} vs {b:?}");
            }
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
