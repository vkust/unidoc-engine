//! PP-OCR CRNN text recognition with CTC greedy decoding.
//!
//! Each crop is resized to height 48 preserving the aspect ratio (width
//! capped at 960 px), normalized with `(x / 255 - 0.5) / 0.5` into an NCHW
//! f32 tensor. The model returns per-timestep class probabilities; greedy
//! CTC decoding collapses repeats and drops the blank class 0.

use std::sync::Mutex;

use image::imageops::{self, FilterType};
use image::RgbImage;
use ort::session::Session;
use ort::value::ValueType;

use crate::ocr::run_f32;
use crate::OcrError;

/// Recognizer input height.
pub(crate) const REC_HEIGHT: u32 = 48;
/// Maximum recognizer input width.
pub(crate) const REC_MAX_WIDTH: u32 = 960;

/// A loaded recognizer together with its character dictionary.
#[derive(Debug)]
pub(crate) struct Recognizer {
    pub name: String,
    session: Mutex<Session>,
    /// Effective CTC dictionary: index 0 is the blank `""`, followed by the
    /// model's character classes (dictionary lines, plus an appended space
    /// when the model uses PP-OCR's `use_space_char`).
    dict: Vec<String>,
    /// Output class count reported by the model at load time, if static.
    classes: Option<usize>,
}

impl Recognizer {
    /// Create a recognizer from a session and the raw dictionary lines
    /// (first line is a space, one character per line).
    pub fn new(name: String, session: Session, dict_lines: Vec<String>) -> Result<Self, OcrError> {
        if session.inputs().len() != 1 || session.outputs().is_empty() {
            return Err(OcrError::Model(format!(
                "recognizer {name}: model must have exactly one input and at least one output"
            )));
        }
        match session.inputs()[0].dtype() {
            ValueType::Tensor { shape, .. }
                if shape.len() == 4 && (shape[1] == 3 || shape[1] < 0) => {}
            other => {
                return Err(OcrError::Model(format!(
                    "recognizer {name}: expected NCHW image input, got {other:?}"
                )));
            }
        }
        let classes = match session.outputs()[0].dtype() {
            ValueType::Tensor { shape, .. } => {
                shape.last().copied().filter(|v| *v > 0).map(|v| v as usize)
            }
            _ => None,
        };
        let mut dict = Vec::with_capacity(dict_lines.len() + 2);
        dict.push(String::new());
        dict.extend(dict_lines);
        match classes {
            Some(c) if c == dict.len() + 1 => dict.push(" ".to_string()),
            Some(c) if c == dict.len() => {}
            Some(c) => {
                return Err(OcrError::Model(format!(
                    "recognizer {name}: model outputs {c} classes, dictionary has {} entries (+ blank)",
                    dict.len() - 1
                )));
            }
            // Dynamic class dimension: assume PP-OCR `use_space_char`; the
            // class count is checked (and the space dropped if unneeded) at
            // inference time.
            None => dict.push(" ".to_string()),
        }
        Ok(Self {
            name,
            session: Mutex::new(session),
            dict,
            classes,
        })
    }

    /// Recognize one line crop; returns `(text, mean confidence)`.
    pub fn recognize(&self, crop: &RgbImage) -> Result<(String, f32), OcrError> {
        let (w, h) = crop.dimensions();
        if w == 0 || h == 0 {
            return Ok((String::new(), 0.0));
        }
        let target_w =
            ((REC_HEIGHT as f32 * w as f32 / h as f32).ceil() as u32).clamp(1, REC_MAX_WIDTH);
        let resized = imageops::resize(crop, target_w, REC_HEIGHT, FilterType::Triangle);
        let plane = target_w as usize * REC_HEIGHT as usize;
        let mut input = vec![0.0f32; 3 * plane];
        for y in 0..REC_HEIGHT {
            for x in 0..target_w {
                let px = resized.get_pixel(x, y);
                let idx = y as usize * target_w as usize + x as usize;
                for c in 0..3 {
                    input[c * plane + idx] = (px[c] as f32 / 255.0 - 0.5) / 0.5;
                }
            }
        }
        let (shape, data) = run_f32(
            &self.session,
            [1, 3, REC_HEIGHT as usize, target_w as usize],
            input,
        )?;
        let (steps, classes) = match shape.as_slice() {
            [1, t, c] if *t >= 0 && *c >= 0 => (*t as usize, *c as usize),
            [t, c] if *t >= 0 && *c >= 0 => (*t as usize, *c as usize),
            _ => {
                return Err(OcrError::Inference(format!(
                    "{}: unexpected recognizer output shape {shape:?}",
                    self.name
                )));
            }
        };
        if steps == 0 || classes == 0 {
            return Ok((String::new(), 0.0));
        }
        if data.len() != steps * classes {
            return Err(OcrError::Inference(format!(
                "{}: output data length {} does not match shape {shape:?}",
                self.name,
                data.len()
            )));
        }
        let dict: &[String] = if classes == self.dict.len() {
            &self.dict
        } else if self.classes.is_none()
            && classes + 1 == self.dict.len()
            && self.dict.last().is_some_and(|s| s == " ")
        {
            &self.dict[..classes]
        } else {
            return Err(OcrError::Model(format!(
                "{}: model outputs {classes} classes, dictionary has {} entries",
                self.name,
                self.dict.len()
            )));
        };

        let mut rows: Vec<Vec<f32>> = Vec::with_capacity(steps);
        for t in 0..steps {
            let row = &data[t * classes..(t + 1) * classes];
            let mut min = f32::INFINITY;
            let mut max = f32::NEG_INFINITY;
            let mut sum = 0.0f64;
            for &v in row {
                if !v.is_finite() {
                    return Err(OcrError::Inference(format!(
                        "{}: recognizer returned non-finite values",
                        self.name
                    )));
                }
                min = min.min(v);
                max = max.max(v);
                sum += v as f64;
            }
            if min >= 0.0 && (sum - 1.0).abs() <= 0.05 {
                rows.push(row.to_vec());
            } else {
                // Model returned raw logits rather than softmax probabilities.
                let mut probs = Vec::with_capacity(classes);
                let mut total = 0.0f64;
                for &v in row {
                    let e = ((v - max) as f64).exp();
                    probs.push(e as f32);
                    total += e;
                }
                if total > 0.0 {
                    for p in &mut probs {
                        *p = (*p as f64 / total) as f32;
                    }
                }
                rows.push(probs);
            }
        }
        Ok(ctc_decode(&rows, dict))
    }
}

/// Greedy CTC decoding of per-timestep class probabilities.
///
/// `logits` holds one probability distribution per timestep; `dict[0]` is the
/// blank class `""` and class index `i` maps directly to `dict[i]`. Repeated
/// consecutive class labels are collapsed and blanks are dropped. The
/// confidence is the mean of the winning probabilities over the collapsed
/// non-blank steps (0.0 when the result is empty).
pub fn ctc_decode(logits: &[Vec<f32>], dict: &[String]) -> (String, f32) {
    let mut text = String::new();
    let mut conf_sum = 0.0f64;
    let mut conf_count = 0usize;
    let mut prev: Option<usize> = None;

    for row in logits {
        if row.is_empty() {
            continue;
        }
        let mut best_idx = 0usize;
        let mut best_prob = f32::NEG_INFINITY;
        for (idx, &value) in row.iter().enumerate() {
            if value > best_prob {
                best_prob = value;
                best_idx = idx;
            }
        }
        if prev != Some(best_idx) && best_idx != 0 {
            if let Some(ch) = dict.get(best_idx) {
                text.push_str(ch);
                conf_sum += best_prob.clamp(0.0, 1.0) as f64;
                conf_count += 1;
            }
        }
        prev = Some(best_idx);
    }

    let confidence = if conf_count > 0 {
        (conf_sum / conf_count as f64) as f32
    } else {
        0.0
    };
    (text, confidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ctc_decode_keeps_repeated_chars_separated_by_blank() {
        // "a", blank, "a" -> "aa" (repeat separated by blank is not collapsed).
        let d = dict(&["", "a", "b", " "]);
        let logits = vec![
            vec![0.0, 0.9, 0.05, 0.05],
            vec![0.9, 0.05, 0.025, 0.025],
            vec![0.0, 0.9, 0.05, 0.05],
            vec![0.0, 0.05, 0.05, 0.9],
            vec![0.0, 0.05, 0.05, 0.9],
        ];
        let (text, conf) = ctc_decode(&logits, &d);
        assert_eq!(text, "aa ");
        assert!((conf - 0.9).abs() < 1e-5);
    }

    #[test]
    fn ctc_decode_empty_and_out_of_range_classes() {
        let d = dict(&["", "a"]);
        let empty = vec![vec![0.9, 0.1], vec![0.9, 0.1]];
        assert_eq!(ctc_decode(&empty, &d), (String::new(), 0.0));
        // Class index beyond the dictionary is skipped without panicking.
        let beyond = vec![vec![0.0, 0.1, 0.9]];
        assert_eq!(ctc_decode(&beyond, &d).0, "");
    }
}
