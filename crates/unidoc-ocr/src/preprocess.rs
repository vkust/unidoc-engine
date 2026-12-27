//! Scan preprocessing for OCR with an invertible coordinate transform.
//!
//! [`preprocess_scan`] prepares a page image for text detection and
//! recognition and returns [`ImageTransform`] mapping processed-image pixels
//! back to the *original* input pixels (and angles relative to the original
//! orientation). Clean upright pages take a cheap subsampled no-op fast path:
//! the image bytes and transform are unchanged, and the OCR engine's internal
//! path borrows the original image instead of cloning it.
//!
//! For degraded scans the pipeline applies, adaptively:
//!
//! * a polarity guard: dark-background / light-ink pages (dark slides,
//!   screenshots, inverted scans) bypass normalization/deskew/upscale so the
//!   light strokes are never blown out by dividing by a dark background;
//! * illumination / soft-shadow normalization (background estimated from
//!   block percentiles, dilated, smoothed and divided out) when the estimated
//!   background of a light paper page varies strongly;
//! * light 3x3 median denoising when the bright-pixel neighbour difference is
//!   clearly noisy;
//! * small-angle deskew (±15°) using a horizontal projection-profile search
//!   on the dark-pixel mask, applied only when the peak is confident;
//! * LANCZOS upscaling when the estimated median text-line height is below
//!   20 px, capped at a 2500 px long side to bound memory.
//!
//! The caller keeps the original RGB image for style extraction; only the
//! returned [`PreprocessResult::image`] is used for detection/recognition.

use std::borrow::Cow;

use image::imageops::{self, FilterType};
use image::{GrayImage, Luma, RgbImage};
use unidoc_model::BBox;

/// Median line height below which the page is upscaled.
const MIN_LINE_HEIGHT: f64 = 20.0;
/// Target median line height after upscaling.
const UPSCALE_TARGET_LINE_HEIGHT: f64 = 22.0;
/// Long-side cap of the processed image (bounds memory use).
const MAX_LONG_SIDE: u32 = 2500;
/// Largest upscale factor applied to very small inputs.
const MAX_UPSCALE: f64 = 3.0;
/// Smallest upscale factor worth a resampling pass.
const MIN_UPSCALE: f64 = 1.05;
/// Background range (p95 - p05 of local background estimates) above which
/// illumination normalization is applied.
const BG_MIN_RANGE: f64 = 45.0;
/// Background brightness (p05) below which illumination normalization is
/// applied even if the gradient is mild.
const BG_MIN_P05: f64 = 190.0;
/// Background grid cell size cap in pixels.
const BG_CELL_MAX: u32 = 16;
/// Dark-pixel threshold on the downscaled working image for skew estimation.
const SKEW_DARK_THRESHOLD: u8 = 170;
/// Maximum absolute deskew angle searched.
const SKEW_MAX_ANGLE_DEG: f64 = 15.0;
/// Smallest deskew angle that is applied.
const SKEW_MIN_ANGLE_DEG: f64 = 0.35;
/// Projection-profile sharpness gain over 0° required to trust a skew angle.
const SKEW_MIN_CONFIDENCE: f64 = 1.20;
/// Long side of the working image used for skew estimation.
const SKEW_WORKING_SIDE: u32 = 800;
/// Dark-pixel threshold for text-band detection.
const LINE_DARK_THRESHOLD: u8 = 160;
/// Median bright-pixel neighbour difference above which denoising runs.
const NOISE_MEDIAN_THRESHOLD: f64 = 5.0;
/// Subsampling stride of the cheap clean-page pre-check (~1/16 of pixels).
const FAST_CHECK_STRIDE: u32 = 4;
/// Blue ink (stamps, signatures) is much bluer than the paper and black/gray
/// print; those pixels are removed before OCR detection so stamps and
/// handwritten signatures do not become text lines merged with real text.
const BLUE_INK_OVER_RED: i16 = 18;
const BLUE_INK_OVER_GREEN: i16 = 8;
/// Minimum number of blue-ink pixels seen on the sparse page sample.
const BLUE_SAMPLE_MIN: usize = 8;
/// Stride used to detect blue ink before paying for a full-resolution pass.
const BLUE_SAMPLE_STRIDE: u32 = 4;
/// Pages whose median luma is below this value are dark-background
/// (light ink on dark paper/slide) and bypass light-paper preprocessing.
const DARK_PAGE_MEDIAN: f64 = 150.0;
/// Fraction of pixels darker than 128 above which the page is dark-background.
const DARK_PAGE_DARK_FRACTION: f64 = 0.55;
/// Equivalent mid-dark guard: a non-bright page with a few bright ink pixels
/// and almost no dark ink is light-text-on-darker-background, not a scan.
const DARK_PAGE_MEDIAN_CEILING: f64 = 210.0;
const DARK_PAGE_BRIGHT_MIN: f64 = 0.005;
const DARK_PAGE_BRIGHT_MAX: f64 = 0.30;
const DARK_PAGE_DARK_INK_MAX: f64 = 0.002;

/// Preprocessed page image and the inverse mapping to the original pixels.
#[derive(Debug, Clone)]
pub struct PreprocessResult {
    /// Processed RGB image to feed to the detector / recognizers.
    pub image: RgbImage,
    /// Maps processed coordinates back to the original input pixels.
    pub to_original: ImageTransform,
}

/// Invertible scale + rotation mapping processed image pixels back to the
/// original input image pixels (top-left origin, continuous edge coordinates).
///
/// Forward mapping from original point `o` to processed point `p`:
///
/// ```text
/// p = c_p + R(angle) * scale * (o - c_o)
/// ```
///
/// where `R(angle)` is a clockwise rotation in y-down image coordinates and
/// `c_o`, `c_p` are the original and processed image centers. The options
/// mirror [`crate::OcrLine::angle`]: `angle_deg` is the clockwise rotation
/// applied to the original image to obtain the processed image, so an angle
/// measured in processed pixels maps back to original pixels by adding
/// `angle_deg` (wrapped to `[0, 360)`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageTransform {
    orig_w: u32,
    orig_h: u32,
    proc_w: u32,
    proc_h: u32,
    scale: f64,
    angle_deg: f64,
}

impl ImageTransform {
    /// Identity transform between two frames of equal size.
    pub fn identity(orig_w: u32, orig_h: u32) -> Self {
        Self {
            orig_w,
            orig_h,
            proc_w: orig_w,
            proc_h: orig_h,
            scale: 1.0,
            angle_deg: 0.0,
        }
    }

    /// Build a transform scaling the original by `scale` and rotating it
    /// clockwise by `angle_deg` degrees about its center. The processed
    /// dimensions are the rounded bounding box of the transformed rectangle.
    pub fn rotate_scale(orig_w: u32, orig_h: u32, scale: f64, angle_deg: f64) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let angle_deg = if angle_deg.is_finite() {
            angle_deg
        } else {
            0.0
        };
        let rad = angle_deg.to_radians();
        let (sin, cos) = rad.sin_cos();
        let scaled_w = f64::from(orig_w) * scale;
        let scaled_h = f64::from(orig_h) * scale;
        let proc_w = ((scaled_w * cos.abs() + scaled_h * sin.abs()).round() as u32).max(1);
        let proc_h = ((scaled_w * sin.abs() + scaled_h * cos.abs()).round() as u32).max(1);
        Self {
            orig_w,
            orig_h,
            proc_w,
            proc_h,
            scale,
            angle_deg,
        }
    }

    /// Whether the transform leaves coordinates unchanged.
    pub fn is_identity(&self) -> bool {
        let wrapped = self.angle_deg.rem_euclid(360.0);
        self.orig_w == self.proc_w
            && self.orig_h == self.proc_h
            && (self.scale - 1.0).abs() <= 1e-9
            && (wrapped <= 1e-9 || 360.0 - wrapped <= 1e-9)
    }

    /// Original input image dimensions `(width, height)`.
    pub fn original_dimensions(&self) -> (u32, u32) {
        (self.orig_w, self.orig_h)
    }

    /// Processed image dimensions `(width, height)`.
    pub fn processed_dimensions(&self) -> (u32, u32) {
        (self.proc_w, self.proc_h)
    }

    /// Scale factor applied to the original image.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Clockwise rotation (degrees) applied to the original image.
    pub fn angle_deg(&self) -> f64 {
        self.angle_deg
    }

    /// Inverse-map a processed point to original pixel coordinates without
    /// clamping (used by the resampler).
    fn inverse_unclamped(&self, point: [f64; 2]) -> [f64; 2] {
        let rad = self.angle_deg.to_radians();
        let (sin, cos) = rad.sin_cos();
        let dx = point[0] - f64::from(self.proc_w) / 2.0;
        let dy = point[1] - f64::from(self.proc_h) / 2.0;
        let rx = (cos * dx + sin * dy) / self.scale;
        let ry = (-sin * dx + cos * dy) / self.scale;
        [
            f64::from(self.orig_w) / 2.0 + rx,
            f64::from(self.orig_h) / 2.0 + ry,
        ]
    }

    fn clamp_point(&self, point: [f64; 2]) -> [f64; 2] {
        let clamp_x = |value: f64| {
            if value.is_finite() {
                value.clamp(0.0, f64::from(self.orig_w))
            } else {
                0.0
            }
        };
        let clamp_y = |value: f64| {
            if value.is_finite() {
                value.clamp(0.0, f64::from(self.orig_h))
            } else {
                0.0
            }
        };
        [clamp_x(point[0]), clamp_y(point[1])]
    }

    /// Map one processed-image point back to original pixels, clamped to the
    /// original image bounds. Non-finite coordinates become `0.0`.
    pub fn map_point(&self, point: [f64; 2]) -> [f64; 2] {
        self.clamp_point(self.inverse_unclamped(point))
    }

    /// Map a processed-image axis-aligned bounding box back to original
    /// pixels. All four corners are transformed, the result is re-ordered to
    /// `[x0 <= x1, y0 <= y1]` and clamped to the original image bounds.
    pub fn map_bbox(&self, bbox: BBox) -> BBox {
        let corners = [
            [bbox[0], bbox[1]],
            [bbox[2], bbox[1]],
            [bbox[2], bbox[3]],
            [bbox[0], bbox[3]],
        ];
        let mut x0 = f64::INFINITY;
        let mut y0 = f64::INFINITY;
        let mut x1 = f64::NEG_INFINITY;
        let mut y1 = f64::NEG_INFINITY;
        for corner in corners {
            let [x, y] = self.map_point(corner);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        [x0, y0, x1, y1]
    }

    /// Map a processed-image quadrilateral back to original pixels; each
    /// corner is clamped to the original image bounds, preserving order.
    pub fn map_quad(&self, quad: [[f64; 2]; 4]) -> [[f64; 2]; 4] {
        quad.map(|point| self.map_point(point))
    }

    /// Map an angle measured in processed-image coordinates (clockwise
    /// degrees, as in [`crate::OcrLine::angle`]) back to the original input
    /// orientation: adds the clockwise preprocessing rotation and wraps to
    /// `[0, 360)`. Values within `1e-4` degrees of `360` snap to `0`.
    pub fn map_angle(&self, angle: f32) -> f32 {
        let raw = f64::from(angle) + self.angle_deg;
        if !raw.is_finite() {
            return 0.0;
        }
        let mut mapped = raw.rem_euclid(360.0);
        if mapped < 1e-4 || 360.0 - mapped < 1e-4 {
            mapped = 0.0;
        }
        mapped as f32
    }
}

/// Internal OCR path result: borrows the original image on the clean/no-op
/// fast path (no clone) and owns the processed image otherwise.
pub(crate) struct PreparedScan<'a> {
    pub(crate) image: Cow<'a, RgbImage>,
    pub(crate) to_original: ImageTransform,
}

/// Preprocess for the OCR engine without cloning clean images.
pub(crate) fn preprocess_for_ocr(image: &RgbImage) -> PreparedScan<'_> {
    let (w, h) = image.dimensions();
    if w >= 32 && h >= 32 && sampled_blue_ink_count(image) >= BLUE_SAMPLE_MIN {
        let cleaned = suppress_blue_ink(image);
        let prepared = preprocess_without_blue_ink(&cleaned);
        let image = Cow::Owned(prepared.image.into_owned());
        return PreparedScan {
            image,
            to_original: prepared.to_original,
        };
    }
    preprocess_without_blue_ink(image)
}

/// Whether a pixel is blue-dominant ink rather than neutral paper/black
/// print (or red/green ink, which stays blue-poor). Thresholds tolerate JPEG
/// chroma noise around black text while catching pale stamps and ballpoint
/// signatures.
fn is_blue_ink(pixel: [u8; 3]) -> bool {
    let r = i16::from(pixel[0]);
    let g = i16::from(pixel[1]);
    let b = i16::from(pixel[2]);
    let over_red = b - r;
    let over_green = b - g;
    // Pale stamp ghosts are close to paper white but slightly cyan/blue;
    // removing any such tint keeps the detector from seeing faint stamp text.
    if r.min(g).min(b) >= 140 {
        return over_red >= 4 && over_green >= 1;
    }
    // Dark blue ballpoint signatures have very little red/green but a
    // noticeably higher blue channel; neutral black print has all channels
    // close together. Very dark pixels below b=35 are left alone to protect
    // black-text edges / black print under the stamp.
    b >= 35 && over_red >= BLUE_INK_OVER_RED && over_green >= BLUE_INK_OVER_GREEN
}

fn sampled_blue_ink_count(image: &RgbImage) -> usize {
    let (w, h) = image.dimensions();
    let mut count = 0usize;
    let mut y = 0u32;
    while y < h {
        let mut x = 0u32;
        while x < w {
            if is_blue_ink(image.get_pixel(x, y).0) {
                count += 1;
                if count >= BLUE_SAMPLE_MIN {
                    return count;
                }
            }
            x += BLUE_SAMPLE_STRIDE;
        }
        y += BLUE_SAMPLE_STRIDE;
    }
    count
}

/// Replace blue-dominant ink and pale blue stamp ghosts with paper white,
/// leaving neutral black print (and red/green ink) intact.
fn suppress_blue_ink(image: &RgbImage) -> RgbImage {
    let (w, h) = image.dimensions();
    RgbImage::from_fn(w, h, |x, y| {
        let pixel = image.get_pixel(x, y);
        if is_blue_ink(pixel.0) {
            image::Rgb([255, 255, 255])
        } else {
            *pixel
        }
    })
}

fn preprocess_without_blue_ink(image: &RgbImage) -> PreparedScan<'_> {
    let (w, h) = image.dimensions();
    let identity = ImageTransform::identity(w, h);
    if w < 32 || h < 32 {
        return PreparedScan {
            image: Cow::Borrowed(image),
            to_original: identity,
        };
    }

    // Cheap subsampled pre-check: one pass over ~1/16 of the pixels. Clean
    // upright pages (and dark-background pages protected by the polarity
    // guard) exit here before any full-resolution pass or clone.
    let sampled = subsample_luma(image, FAST_CHECK_STRIDE);
    let hist = luma_histogram(&sampled);
    let total = sampled.width() * sampled.height();
    if is_dark_background(&hist, total) || is_clean_fast_path(&sampled, &hist, w, h) {
        return PreparedScan {
            image: Cow::Borrowed(image),
            to_original: identity,
        };
    }

    prepare_scan_full(image, identity)
}

/// Normalize illumination / paper shading on a single OCR line crop
/// (shadowed handwriting photos, soft gradients) and stretch the ink/paper
/// contrast. The crop is converted to grayscale; geometry is unchanged.
pub(crate) fn normalize_crop_background(image: &RgbImage) -> RgbImage {
    let (w, h) = image.dimensions();
    if w < 8 || h < 8 {
        return image.clone();
    }
    let gray = luma_image(image);
    // Coarse blocks (~1/6 of the short side) so a block contains paper
    // pixels even on a single text line, matching the crop experiments.
    let cell = ((w.min(h) as f64 / 6.0).round() as u32).clamp(8, 64);
    let grid = background_grid_with_cell(&gray, cell);
    let normalized = normalize_background(&gray, &grid);
    let stretched = GrayImage::from_fn(w, h, |x, y| {
        let value = f64::from(normalized.get_pixel(x, y)[0]);
        let out = ((value - 60.0) * (255.0 / 170.0)).clamp(0.0, 255.0).round() as u8;
        Luma([out])
    });
    rgb_from_gray(&stretched)
}

/// Preprocess an RGB scan for OCR and return the processed image together
/// with the inverse geometry map to the original pixels.
///
/// Clean upright images (uniform bright background, low noise, no confident
/// skew, text line height already adequate) are returned unchanged with an
/// identity transform via a cheap subsampled pre-check. Dark-background /
/// light-ink pages are left unchanged by the polarity guard. The input image
/// is never mutated.
pub fn preprocess_scan(image: &RgbImage) -> PreprocessResult {
    let prepared = preprocess_for_ocr(image);
    PreprocessResult {
        image: prepared.image.into_owned(),
        to_original: prepared.to_original,
    }
}

/// Cheap clean-page decision on the ~1/16 subsample: uniform bright
/// background, low noise, no confident skew and either no dark ink or an
/// adequate estimated text-line height. Any failed check falls through to the
/// full-resolution pipeline.
fn is_clean_fast_path(sampled: &GrayImage, hist: &[u32; 256], orig_w: u32, orig_h: u32) -> bool {
    let cell = (background_cell(orig_w, orig_h) as f64 / f64::from(FAST_CHECK_STRIDE))
        .round()
        .max(1.0) as u32;
    let cell = cell.min(sampled.width()).min(sampled.height()).max(1);
    let grid = background_grid_with_cell(sampled, cell);
    let (p05, p95) = grid.percentiles();
    if (p95 - p05) > BG_MIN_RANGE || p05 < BG_MIN_P05 {
        return false;
    }
    if estimate_noise(sampled) > NOISE_MEDIAN_THRESHOLD {
        return false;
    }
    if estimate_skew(sampled) != 0.0 {
        return false;
    }
    let dark_count: u32 = hist[..usize::from(LINE_DARK_THRESHOLD)].iter().sum();
    if dark_count < 5 {
        return true; // blank / no text bands: nothing to normalize or upscale
    }
    median_line_height_scaled(sampled, f64::from(FAST_CHECK_STRIDE)) >= MIN_LINE_HEIGHT
}

/// Full-resolution pipeline for pages that failed the clean fast path.
fn prepare_scan_full<'a>(image: &'a RgbImage, identity: ImageTransform) -> PreparedScan<'a> {
    let (w, h) = image.dimensions();
    let raw_luma = luma_image(image);
    // Defensive polarity guard (the subsampled pre-check normally catches
    // this): never apply light-paper background normalization to a
    // dark-background / light-ink page.
    let full_hist = luma_histogram(&raw_luma);
    if is_dark_background(&full_hist, w * h) {
        return PreparedScan {
            image: Cow::Borrowed(image),
            to_original: identity,
        };
    }

    let grid = background_grid(&raw_luma);
    let (p05, p95) = grid.percentiles();
    let needs_bg_norm = (p95 - p05) > BG_MIN_RANGE || p05 < BG_MIN_P05;
    let needs_denoise = estimate_noise(&raw_luma) > NOISE_MEDIAN_THRESHOLD;

    let mut current = if needs_bg_norm {
        normalize_background(&raw_luma, &grid)
    } else {
        raw_luma
    };
    if needs_denoise {
        current = median3(&current);
    }

    let mut transform = identity.clone();
    let mut changed = needs_bg_norm || needs_denoise;

    let skew_deg = estimate_skew(&current);
    if skew_deg != 0.0 {
        let rotation = ImageTransform::rotate_scale(w, h, 1.0, skew_deg);
        current = warp_bicubic(&current, &rotation);
        transform = rotation;
        changed = true;
    }

    // Estimate text line height on the upright (possibly deskewed) page and
    // upscale low-resolution text before detection/recognition.
    let line_height = median_line_height(&current);
    if line_height > 0.0 && line_height < MIN_LINE_HEIGHT {
        let long_side = current.width().max(current.height()) as f64;
        let scale = (UPSCALE_TARGET_LINE_HEIGHT / line_height)
            .min(f64::from(MAX_LONG_SIDE) / long_side)
            .min(MAX_UPSCALE);
        if scale >= MIN_UPSCALE {
            let upscaled = ImageTransform::rotate_scale(w, h, scale, skew_deg);
            let (new_w, new_h) = upscaled.processed_dimensions();
            current = imageops::resize(&current, new_w, new_h, FilterType::Lanczos3);
            transform = upscaled;
            changed = true;
        }
    }

    if !changed {
        return PreparedScan {
            image: Cow::Borrowed(image),
            to_original: identity,
        };
    }
    PreparedScan {
        image: Cow::Owned(rgb_from_gray(&current)),
        to_original: transform,
    }
}

fn luma_at(image: &RgbImage, x: u32, y: u32) -> u8 {
    let pixel = image.get_pixel(x, y);
    ((77 * u32::from(pixel[0]) + 150 * u32::from(pixel[1]) + 29 * u32::from(pixel[2]) + 128) >> 8)
        as u8
}

fn luma_image(image: &RgbImage) -> GrayImage {
    let (w, h) = image.dimensions();
    GrayImage::from_fn(w, h, |x, y| Luma([luma_at(image, x, y)]))
}

/// Subsample luma at cell centers (`offset = stride/2`) for the cheap
/// clean-page pre-check. The returned image is ~1/stride² of the input.
fn subsample_luma(image: &RgbImage, stride: u32) -> GrayImage {
    let (w, h) = image.dimensions();
    let stride = stride.max(1);
    let offset = stride / 2;
    let sample_len = |dim: u32| -> u32 {
        if dim > offset {
            (dim - offset).div_ceil(stride)
        } else {
            1
        }
    };
    let sw = sample_len(w);
    let sh = sample_len(h);
    GrayImage::from_fn(sw, sh, |sx, sy| {
        let x = (sx * stride + offset).min(w.saturating_sub(1));
        let y = (sy * stride + offset).min(h.saturating_sub(1));
        Luma([luma_at(image, x, y)])
    })
}

fn luma_histogram(gray: &GrayImage) -> [u32; 256] {
    let mut hist = [0u32; 256];
    for pixel in gray.pixels() {
        hist[pixel[0] as usize] += 1;
    }
    hist
}

/// Value at quantile `q` (0..=1) of a 256-bin luma histogram.
fn histogram_percentile(hist: &[u32; 256], total: u32, q: f64) -> f64 {
    if total == 0 {
        return 255.0;
    }
    let target = (q * f64::from(total)).ceil().max(1.0) as u32;
    let mut acc = 0u32;
    for (value, &count) in hist.iter().enumerate() {
        acc += count;
        if acc >= target {
            return value as f64;
        }
    }
    255.0
}

/// Polarity guard: true for pages whose background is dark and whose ink is
/// lighter (inverted scans, dark slides/screenshots) or which are mostly
/// dark. Light-paper normalization/deskew heuristics assume dark ink on a
/// bright background; applying them to such pages can clip light strokes to
/// white and erase text.
fn is_dark_background(hist: &[u32; 256], total: u32) -> bool {
    if total == 0 {
        return false;
    }
    let fraction = |range: std::ops::Range<usize>| -> f64 {
        let sum: u32 = hist[range].iter().sum();
        f64::from(sum) / f64::from(total)
    };
    let median = histogram_percentile(hist, total, 0.5);
    let dark_128 = fraction(0..128);
    let dark_ink = fraction(0..90);
    let bright = fraction(201..256);
    if median < DARK_PAGE_MEDIAN || dark_128 > DARK_PAGE_DARK_FRACTION {
        return true;
    }
    // Mid-dark background with sparse light ink and essentially no dark ink.
    median < DARK_PAGE_MEDIAN_CEILING
        && bright > DARK_PAGE_BRIGHT_MIN
        && bright < DARK_PAGE_BRIGHT_MAX
        && dark_ink < DARK_PAGE_DARK_INK_MAX
}

fn rgb_from_gray(gray: &GrayImage) -> RgbImage {
    let (w, h) = gray.dimensions();
    RgbImage::from_fn(w, h, |x, y| {
        let value = gray.get_pixel(x, y)[0];
        image::Rgb([value, value, value])
    })
}

/// Smoothed local background estimates on a coarse block grid.
struct BackgroundGrid {
    cols: usize,
    rows: usize,
    cell: u32,
    values: Vec<f64>,
}

impl BackgroundGrid {
    /// 5th and 95th percentile of the smoothed grid values.
    fn percentiles(&self) -> (f64, f64) {
        if self.values.is_empty() {
            return (255.0, 255.0);
        }
        let mut sorted = self.values.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let last = sorted.len() - 1;
        let lo = ((last as f64) * 0.05).round() as usize;
        let hi = ((last as f64) * 0.95).round() as usize;
        (sorted[lo.min(last)], sorted[hi.min(last)])
    }

    /// Bilinearly sampled background value at pixel `(x, y)`.
    fn sample(&self, x: u32, y: u32) -> f64 {
        let gx =
            ((f64::from(x) + 0.5) / f64::from(self.cell) - 0.5).clamp(0.0, (self.cols - 1) as f64);
        let gy =
            ((f64::from(y) + 0.5) / f64::from(self.cell) - 0.5).clamp(0.0, (self.rows - 1) as f64);
        let x0 = gx.floor() as usize;
        let y0 = gy.floor() as usize;
        let x1 = (x0 + 1).min(self.cols - 1);
        let y1 = (y0 + 1).min(self.rows - 1);
        let fx = gx - x0 as f64;
        let fy = gy - y0 as f64;
        let at = |r: usize, c: usize| self.values[r * self.cols + c];
        at(y0, x0) * (1.0 - fy) * (1.0 - fx)
            + at(y0, x1) * (1.0 - fy) * fx
            + at(y1, x0) * fy * (1.0 - fx)
            + at(y1, x1) * fy * fx
    }
}

fn background_cell(w: u32, h: u32) -> u32 {
    ((w.min(h) as f64 / 24.0).round() as u32)
        .clamp(4, BG_CELL_MAX)
        .min(w)
        .min(h)
        .max(1)
}

fn background_grid(gray: &GrayImage) -> BackgroundGrid {
    let (w, h) = gray.dimensions();
    background_grid_with_cell(gray, background_cell(w, h))
}

fn background_grid_with_cell(gray: &GrayImage, cell: u32) -> BackgroundGrid {
    let (w, h) = gray.dimensions();
    let cell = cell.min(w).min(h).max(1);
    let cols = w.div_ceil(cell) as usize;
    let rows = h.div_ceil(cell) as usize;
    let mut raw = vec![0.0f64; cols * rows];
    for r in 0..rows {
        let y0 = r as u32 * cell;
        let y1 = (y0 + cell).min(h);
        for c in 0..cols {
            let x0 = c as u32 * cell;
            let x1 = (x0 + cell).min(w);
            let mut hist = [0u32; 256];
            let mut count = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    hist[gray.get_pixel(x, y)[0] as usize] += 1;
                    count += 1;
                }
            }
            // 90th percentile: paper brightness inside the cell while
            // ignoring dark ink pixels.
            let target = ((f64::from(count) * 0.9).ceil() as u32).max(1);
            let mut acc = 0u32;
            let mut value = 255u8;
            for (index, &bins) in hist.iter().enumerate() {
                acc += bins;
                if acc >= target {
                    value = index as u8;
                    break;
                }
            }
            raw[r * cols + c] = f64::from(value);
        }
    }

    // Dilate with a 3x3 max window (removes dark blocks) then smooth with a
    // 3x3 mean window, clamping at the grid edges.
    let mut dilated = vec![0.0f64; cols * rows];
    for r in 0..rows {
        for c in 0..cols {
            let mut max_value = 0.0f64;
            for dr in -1i32..=1 {
                let rr = (r as i32 + dr).clamp(0, rows as i32 - 1) as usize;
                for dc in -1i32..=1 {
                    let cc = (c as i32 + dc).clamp(0, cols as i32 - 1) as usize;
                    max_value = max_value.max(raw[rr * cols + cc]);
                }
            }
            dilated[r * cols + c] = max_value;
        }
    }
    let mut values = vec![0.0f64; cols * rows];
    for r in 0..rows {
        for c in 0..cols {
            let mut sum = 0.0f64;
            for dr in -1i32..=1 {
                let rr = (r as i32 + dr).clamp(0, rows as i32 - 1) as usize;
                for dc in -1i32..=1 {
                    let cc = (c as i32 + dc).clamp(0, cols as i32 - 1) as usize;
                    sum += dilated[rr * cols + cc];
                }
            }
            values[r * cols + c] = sum / 9.0;
        }
    }
    BackgroundGrid {
        cols,
        rows,
        cell,
        values,
    }
}

fn normalize_background(gray: &GrayImage, grid: &BackgroundGrid) -> GrayImage {
    let (w, h) = gray.dimensions();
    GrayImage::from_fn(w, h, |x, y| {
        let background = grid.sample(x, y).max(1.0);
        let value = (255.0 * f64::from(gray.get_pixel(x, y)[0]) / background)
            .round()
            .clamp(0.0, 255.0);
        Luma([value as u8])
    })
}

/// Median absolute difference between horizontally adjacent bright pixels
/// (sampled on a 2-px lattice); clean scans are ~0, grainy photos are high.
fn estimate_noise(gray: &GrayImage) -> f64 {
    let (w, h) = gray.dimensions();
    let mut diffs: Vec<u8> = Vec::new();
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x + 1 < w {
            let a = gray.get_pixel(x, y)[0];
            let b = gray.get_pixel(x + 1, y)[0];
            if a > 160 && b > 160 {
                diffs.push(a.abs_diff(b));
            }
            x += 2;
        }
        y += 2;
    }
    if diffs.len() < 32 {
        return 0.0;
    }
    let mid = diffs.len() / 2;
    diffs.select_nth_unstable(mid);
    f64::from(diffs[mid])
}

fn median3(gray: &GrayImage) -> GrayImage {
    let (w, h) = gray.dimensions();
    if w == 0 || h == 0 {
        return gray.clone();
    }
    let mut out = GrayImage::new(w, h);
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let mut values = [
                gray.get_pixel(xm, ym)[0],
                gray.get_pixel(x, ym)[0],
                gray.get_pixel(xp, ym)[0],
                gray.get_pixel(xm, y)[0],
                gray.get_pixel(x, y)[0],
                gray.get_pixel(xp, y)[0],
                gray.get_pixel(xm, yp)[0],
                gray.get_pixel(x, yp)[0],
                gray.get_pixel(xp, yp)[0],
            ];
            values.sort_unstable();
            out.put_pixel(x, y, Luma([values[4]]));
        }
    }
    out
}

/// Estimate the clockwise deskew rotation from a horizontal projection
/// profile of the dark-pixel mask. Returns `0.0` unless the peak is both
/// non-trivial (`>= SKEW_MIN_ANGLE_DEG`) and clearly sharper than 0°
/// (`>= SKEW_MIN_CONFIDENCE`).
fn estimate_skew(gray: &GrayImage) -> f64 {
    let (w, h) = gray.dimensions();
    if w < 32 || h < 32 {
        return 0.0;
    }
    let long = f64::from(w.max(h));
    let ratio = (f64::from(SKEW_WORKING_SIDE) / long).min(1.0);
    let sw = ((f64::from(w) * ratio).round() as u32).max(1);
    let sh = ((f64::from(h) * ratio).round() as u32).max(1);
    let small = if (sw, sh) == (w, h) {
        gray.clone()
    } else {
        imageops::resize(gray, sw, sh, FilterType::Triangle)
    };
    let cx = f64::from(sw) / 2.0;
    let cy = f64::from(sh) / 2.0;
    let mut xs: Vec<f64> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for y in 0..sh {
        for x in 0..sw {
            if small.get_pixel(x, y)[0] < SKEW_DARK_THRESHOLD {
                xs.push(f64::from(x) - cx);
                ys.push(f64::from(y) - cy);
            }
        }
    }
    if xs.len() < 40 {
        return 0.0;
    }
    let mut hist = vec![0u32; sh as usize * 3 + 64];
    let mut score_at = |angle_deg: f64| -> f64 {
        hist.fill(0);
        let (sin, cos) = angle_deg.to_radians().sin_cos();
        for index in 0..xs.len() {
            let row = sin * xs[index] + cos * ys[index] + cy;
            let bin = row.round();
            if bin >= 0.0 && (bin as usize) < hist.len() {
                hist[bin as usize] += 1;
            }
        }
        hist.iter()
            .map(|&count| {
                let count = f64::from(count);
                count * count
            })
            .sum()
    };

    let base = score_at(0.0);
    if base.is_nan() || base <= 0.0 {
        return 0.0;
    }
    let mut best_angle = 0.0f64;
    let mut best_score = base;
    let mut angle = -SKEW_MAX_ANGLE_DEG;
    while angle <= SKEW_MAX_ANGLE_DEG + 1e-9 {
        let score = score_at(angle);
        if score > best_score {
            best_score = score;
            best_angle = angle;
        }
        angle += 1.0;
    }
    let center = best_angle;
    let mut delta = -1.0;
    while delta <= 1.0 + 1e-9 {
        let candidate = center + delta;
        let score = score_at(candidate);
        if score > best_score {
            best_score = score;
            best_angle = candidate;
        }
        delta += 0.1;
    }
    let confidence = best_score / base;
    if best_angle.abs() >= SKEW_MIN_ANGLE_DEG && confidence >= SKEW_MIN_CONFIDENCE {
        (best_angle * 100.0).round() / 100.0
    } else {
        0.0
    }
}

/// Estimate the median text-line height (pixels) from dark-pixel row bands.
/// Returns `0.0` when no plausible bands are found.
fn median_line_height(gray: &GrayImage) -> f64 {
    median_line_height_scaled(gray, 1.0)
}

/// Like [`median_line_height`] on a downscaled/subsampled luma image, where
/// one row represents `row_scale` original pixels.
fn median_line_height_scaled(gray: &GrayImage, row_scale: f64) -> f64 {
    let (w, h) = gray.dimensions();
    if w == 0 || h == 0 || row_scale.is_nan() || row_scale <= 0.0 {
        return 0.0;
    }
    let mut row_counts = vec![0u32; h as usize];
    for y in 0..h {
        let mut count = 0u32;
        for x in 0..w {
            if gray.get_pixel(x, y)[0] < LINE_DARK_THRESHOLD {
                count += 1;
            }
        }
        row_counts[y as usize] = count;
    }
    let threshold = ((f64::from(w) * 0.008) as u32).max(3);
    let mut heights: Vec<f64> = Vec::new();
    let mut start: Option<u32> = None;
    let mut end = 0u32;
    let mut gap = 0u32;
    for y in 0..h {
        if row_counts[y as usize] > threshold {
            if start.is_none() {
                start = Some(y);
            }
            gap = 0;
            end = y;
        } else if start.is_some() {
            gap += 1;
            if gap > 2 {
                let height = (end - start.unwrap() + 1) as f64 * row_scale;
                if (5.0..=120.0).contains(&height) {
                    heights.push(height);
                }
                start = None;
            }
        }
    }
    if let Some(s) = start {
        let height = (end - s + 1) as f64 * row_scale;
        if (5.0..=120.0).contains(&height) {
            heights.push(height);
        }
    }
    if heights.is_empty() {
        return 0.0;
    }
    heights.sort_by(|a, b| a.total_cmp(b));
    let mid = heights.len() / 2;
    if heights.len() % 2 == 1 {
        heights[mid]
    } else {
        (heights[mid - 1] + heights[mid]) / 2.0
    }
}

fn cubic_weights(t: f64) -> [f64; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        -0.5 * t + t2 - 0.5 * t3,
        1.0 - 2.5 * t2 + 1.5 * t3,
        0.5 * t + 2.0 * t2 - 1.5 * t3,
        -0.5 * t2 + 0.5 * t3,
    ]
}

/// Rotate/scale `gray` into the processed frame using Catmull-Rom bicubic
/// sampling; pixels outside the source are white.
fn warp_bicubic(gray: &GrayImage, transform: &ImageTransform) -> GrayImage {
    let (out_w, out_h) = transform.processed_dimensions();
    let (out_w, out_h) = (out_w.max(1), out_h.max(1));
    let in_w = gray.width() as i64;
    let in_h = gray.height() as i64;
    let (sin, cos) = transform.angle_deg.to_radians().sin_cos();
    let inv_scale = 1.0 / transform.scale;
    let src_cx = f64::from(gray.width()) / 2.0;
    let src_cy = f64::from(gray.height()) / 2.0;
    let dst_cx = f64::from(out_w) / 2.0;
    let dst_cy = f64::from(out_h) / 2.0;
    let sample = |x: i64, y: i64| -> f64 {
        if x < 0 || y < 0 || x >= in_w || y >= in_h {
            255.0
        } else {
            f64::from(gray.get_pixel(x as u32, y as u32)[0])
        }
    };
    let mut out = GrayImage::new(out_w, out_h);
    for y in 0..out_h {
        let dy = f64::from(y) + 0.5 - dst_cy;
        for x in 0..out_w {
            let dx = f64::from(x) + 0.5 - dst_cx;
            let rx = (cos * dx + sin * dy) * inv_scale;
            let ry = (-sin * dx + cos * dy) * inv_scale;
            let sx = src_cx + rx - 0.5;
            let sy = src_cy + ry - 0.5;
            let x0 = sx.floor() as i64;
            let y0 = sy.floor() as i64;
            let fx = sx - x0 as f64;
            let fy = sy - y0 as f64;
            let wx = cubic_weights(fx);
            let wy = cubic_weights(fy);
            let mut sum = 0.0f64;
            for (j, wy_j) in wy.iter().enumerate() {
                let yy = y0 + j as i64 - 1;
                let mut row_sum = 0.0f64;
                for (i, wx_i) in wx.iter().enumerate() {
                    let xx = x0 + i as i64 - 1;
                    row_sum += wx_i * sample(xx, yy);
                }
                sum += wy_j * row_sum;
            }
            let value = sum.round().clamp(0.0, 255.0) as u8;
            out.put_pixel(x, y, Luma([value]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn fixture(name: &str) -> RgbImage {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/images")
            .join(name);
        image::open(path).unwrap().to_rgb8()
    }

    #[test]
    fn preprocess_for_ocr_borrows_clean_image_and_owns_degraded_ones() {
        let upright = fixture("ocr_upright.png");
        let prepared = preprocess_for_ocr(&upright);
        match &prepared.image {
            Cow::Borrowed(borrowed) => assert!(std::ptr::eq(*borrowed, &upright)),
            Cow::Owned(_) => panic!("clean upright image must take the borrowed fast path"),
        }
        assert!(prepared.to_original.is_identity());

        for name in ["ocr_skew_shadow.png", "ocr_lowdpi.png"] {
            let img = fixture(name);
            let prepared = preprocess_for_ocr(&img);
            assert!(
                matches!(prepared.image, Cow::Owned(_)),
                "{name} must be processed (owned image)"
            );
            assert!(!prepared.to_original.is_identity(), "{name}");
        }
    }

    #[test]
    fn blue_ink_is_suppressed_before_ocr_while_black_print_stays_dark() {
        let mut image = RgbImage::from_pixel(64, 64, Rgb([246, 246, 242]));
        for x in 8..56 {
            image.put_pixel(x, 12, Rgb([18, 18, 18]));
            image.put_pixel(x, 36, Rgb([40, 60, 170]));
        }
        let cleaned = suppress_blue_ink(&image);
        assert_eq!(cleaned.get_pixel(20, 12), &Rgb([18, 18, 18]));
        assert_eq!(cleaned.get_pixel(20, 36), &Rgb([255, 255, 255]));
        // Very dark neutral/black pixels survive even with slight blue JPEG
        // fringe (b < 35), while pale stamp ghosts are removed.
        let mut ghost = image.clone();
        ghost.put_pixel(24, 36, Rgb([0, 0, 18]));
        ghost.put_pixel(28, 36, Rgb([238, 241, 250]));
        let cleaned = suppress_blue_ink(&ghost);
        assert_eq!(cleaned.get_pixel(24, 36), &Rgb([0, 0, 18]));
        assert_eq!(cleaned.get_pixel(28, 36), &Rgb([255, 255, 255]));

        // Blue ink forces an owned OCR image; neutral black print stays dark
        // and the blue signature/stamp becomes paper white.
        let prepared = preprocess_for_ocr(&image);
        assert!(matches!(prepared.image, Cow::Owned(_)));
        assert!(prepared.to_original.is_identity());
        assert!(prepared.image.get_pixel(20, 12)[0] < 80);
        assert!(prepared.image.get_pixel(20, 36)[0] > 220);
    }

    #[test]
    fn normalize_crop_background_flattens_shadow_and_keeps_ink_dark() {
        // Light paper with a strong left-to-right shadow gradient and two dark
        // ink bars, like a shadowed handwriting line crop.
        let (w, h) = (240u32, 60u32);
        let mut img = RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let bg = (140.0 + 110.0 * x as f32 / (w - 1) as f32) as u8;
                let ink = (22..28).contains(&y) || (34..40).contains(&y);
                let value = if ink && (20..220).contains(&x) {
                    30
                } else {
                    bg
                };
                img.put_pixel(x, y, Rgb([value, value, value]));
            }
        }
        let out = normalize_crop_background(&img);
        assert_eq!(out.dimensions(), (w, h));
        // Paper on both the dark and bright side is normalized to near white.
        for (x, y) in [(10u32, 8u32), (120, 8), (230, 8), (10, 52), (230, 52)] {
            let px = out.get_pixel(x, y)[0];
            assert!(px >= 220, "paper ({x},{y}) is {px}");
        }
        // Ink stays dark on both sides (ink on the shadowed and lit side).
        for (x, y) in [(60u32, 24u32), (180, 24), (60, 36), (180, 36)] {
            let px = out.get_pixel(x, y)[0];
            assert!(px <= 120, "ink ({x},{y}) is {px}");
        }
        // Degenerate tiny crops are returned unchanged.
        let tiny = RgbImage::from_pixel(4, 4, Rgb([200, 10, 10]));
        assert_eq!(normalize_crop_background(&tiny), tiny);
    }

    #[test]
    fn preprocess_for_ocr_borrows_blank_and_inverted_pages() {
        let blank = RgbImage::from_pixel(320, 200, Rgb([255, 255, 255]));
        let prepared = preprocess_for_ocr(&blank);
        assert!(matches!(prepared.image, Cow::Borrowed(_)));
        assert!(prepared.to_original.is_identity());

        let upright = fixture("ocr_upright.png");
        let inverted = RgbImage::from_fn(upright.width(), upright.height(), |x, y| {
            let pixel = upright.get_pixel(x, y);
            Rgb([255 - pixel[0], 255 - pixel[1], 255 - pixel[2]])
        });
        let prepared = preprocess_for_ocr(&inverted);
        assert!(matches!(prepared.image, Cow::Borrowed(_)));
        assert!(prepared.to_original.is_identity());
    }
}
