use std::path::PathBuf;

use image::{Rgb, RgbImage};
use unidoc_ocr::{preprocess_scan, ImageTransform, OcrEngine, OcrOptions, PreprocessResult};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name)
}

fn load(name: &str) -> RgbImage {
    image::open(fixture(name))
        .unwrap_or_else(|err| panic!("cannot open fixture {name}: {err}"))
        .to_rgb8()
}

fn models_dir() -> Option<PathBuf> {
    std::env::var_os("UNIDOC_MODELS_DIR")
        .map(PathBuf::from)
        .filter(|p| p.join("manifest.json").exists())
}

fn engine() -> Option<OcrEngine> {
    models_dir().map(|dir| OcrEngine::load(&dir).unwrap())
}

fn joined_text(lines: &[unidoc_ocr::OcrLine]) -> String {
    lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn rgb_luma(pixel: &Rgb<u8>) -> u32 {
    (77 * u32::from(pixel[0]) + 150 * u32::from(pixel[1]) + 29 * u32::from(pixel[2]) + 128) >> 8
}

fn assert_close_point(actual: [f64; 2], expected: [f64; 2], eps: f64) {
    assert!(
        (actual[0] - expected[0]).abs() <= eps && (actual[1] - expected[1]).abs() <= eps,
        "point {actual:?} != {expected:?} (eps {eps})"
    );
}

fn assert_inside(bbox: [f64; 4], w: u32, h: u32, slack: f64, context: &str) {
    assert!(
        bbox[0] >= -slack
            && bbox[1] >= -slack
            && bbox[2] <= w as f64 + slack
            && bbox[3] <= h as f64 + slack,
        "{context}: bbox {bbox:?} outside {w}x{h}"
    );
    assert!(
        bbox[0] <= bbox[2] && bbox[1] <= bbox[3],
        "{context}: bbox {bbox:?} is not ordered"
    );
}

#[test]
fn identity_transform_is_noop_and_clamps() {
    let transform = ImageTransform::identity(100, 50);
    assert!(transform.is_identity());
    assert_eq!(transform.original_dimensions(), (100, 50));
    assert_eq!(transform.processed_dimensions(), (100, 50));
    assert_eq!(transform.scale(), 1.0);
    assert_eq!(transform.angle_deg(), 0.0);

    assert_eq!(
        transform.map_bbox([10.0, 5.0, 90.0, 45.0]),
        [10.0, 5.0, 90.0, 45.0]
    );
    assert_close_point(transform.map_point([12.5, 7.25]), [12.5, 7.25], 1e-12);
    let quad = [[1.0, 2.0], [3.0, 4.0], [5.0, 6.0], [7.0, 8.0]];
    assert_eq!(transform.map_quad(quad), quad);
    assert_eq!(transform.map_angle(0.0), 0.0);
    assert_eq!(transform.map_angle(90.0), 90.0);
    assert_eq!(transform.map_angle(270.0), 270.0);

    // Out-of-bounds coordinates clamp to the original frame.
    assert_eq!(
        transform.map_bbox([-10.0, -5.0, 120.0, 60.0]),
        [0.0, 0.0, 100.0, 50.0]
    );
    // Reversed corners are re-ordered by map_bbox.
    assert_eq!(
        transform.map_bbox([90.0, 45.0, 10.0, 5.0]),
        [10.0, 5.0, 90.0, 45.0]
    );
    let clamped_quad = transform.map_quad([[-5.0, 60.0], [150.0, -3.0], [101.0, 51.0], [2.0, 2.0]]);
    assert_eq!(
        clamped_quad,
        [[0.0, 50.0], [100.0, 0.0], [100.0, 50.0], [2.0, 2.0]]
    );
}

#[test]
fn rotate_scale_inverse_maps_known_points_and_angles() {
    // Pure 2x upscale: processed coordinates are c_p + 2 * (original - c_o).
    let up = ImageTransform::rotate_scale(100, 80, 2.0, 0.0);
    assert!(!up.is_identity());
    assert_eq!(up.original_dimensions(), (100, 80));
    assert_eq!(up.processed_dimensions(), (200, 160));
    assert_eq!(up.scale(), 2.0);
    assert_eq!(up.angle_deg(), 0.0);
    assert_close_point(up.map_point([100.0, 80.0]), [50.0, 40.0], 1e-9);
    // Forward map of original (10, 20) is (20, 40).
    assert_close_point(up.map_point([20.0, 40.0]), [10.0, 20.0], 1e-9);
    assert_eq!(up.map_angle(90.0), 90.0);
    assert_eq!(up.map_angle(37.5), 37.5);

    // 90 degree clockwise rotation swaps width and height: the processed
    // point = c_p + R(90) * (original - c_o).
    let rot = ImageTransform::rotate_scale(100, 80, 1.0, 90.0);
    assert_eq!(rot.processed_dimensions(), (80, 100));
    assert_eq!(rot.angle_deg(), 90.0);
    assert_close_point(rot.map_point([40.0, 50.0]), [50.0, 40.0], 1e-9);
    // Forward map of original (10, 20) is (60, 10).
    assert_close_point(rot.map_point([60.0, 10.0]), [10.0, 20.0], 1e-9);
    assert_eq!(rot.map_angle(0.0), 90.0);
    assert_eq!(rot.map_angle(270.0), 0.0);
    assert_eq!(rot.map_angle(30.0), 120.0);

    // Combined scale and negative (counter-clockwise deskew) rotation.
    let combined = ImageTransform::rotate_scale(100, 80, 1.5, -3.5);
    assert!(combined.angle_deg() < 0.0);
    let (pw, ph) = combined.processed_dimensions();
    let rad = (-3.5f64).to_radians();
    let (sin, cos) = (rad.sin(), rad.cos());
    let dx = 1.5 * (10.0 - 50.0);
    let dy = 1.5 * (20.0 - 40.0);
    let px = pw as f64 / 2.0 + cos * dx - sin * dy;
    let py = ph as f64 / 2.0 + sin * dx + cos * dy;
    assert_close_point(combined.map_point([px, py]), [10.0, 20.0], 1e-6);
    // Reported angles add the clockwise preprocessing rotation, wrapped to
    // [0, 360).
    let mapped = combined.map_angle(0.0);
    assert!((mapped - 356.5).abs() < 1e-3, "mapped angle {mapped}");
    let wrapped = combined.map_angle(270.0);
    assert!((wrapped - 266.5).abs() < 1e-3, "wrapped angle {wrapped}");
}

#[test]
fn map_bbox_and_quad_are_ordered_and_clamped() {
    let transform = ImageTransform::rotate_scale(100, 80, 1.5, 10.0);
    let (pw, ph) = transform.processed_dimensions();

    // A box around the whole processed frame maps onto the original frame.
    let full = transform.map_bbox([0.0, 0.0, pw as f64, ph as f64]);
    for (actual, expected) in full.iter().zip([0.0, 0.0, 100.0, 80.0]) {
        assert!((actual - expected).abs() < 0.25, "{full:?}");
    }

    let inner = [
        pw as f64 * 0.25,
        ph as f64 * 0.3,
        pw as f64 * 0.7,
        ph as f64 * 0.6,
    ];
    let mapped = transform.map_bbox(inner);
    assert_inside(mapped, 100, 80, 0.0, "inner bbox");
    assert!(mapped[2] - mapped[0] > 1.0 && mapped[3] - mapped[1] > 1.0);
    let quad = transform.map_quad([
        [inner[0], inner[1]],
        [inner[2], inner[1]],
        [inner[2], inner[3]],
        [inner[0], inner[3]],
    ]);
    for point in quad {
        assert!(point[0] >= 0.0 && point[0] <= 100.0);
        assert!(point[1] >= 0.0 && point[1] <= 80.0);
    }
    let min_x = quad.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let max_x = quad.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
    let min_y = quad.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max_y = quad.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
    for (actual, expected) in [min_x, min_y, max_x, max_y].iter().zip(mapped) {
        assert!((actual - expected).abs() < 1e-9);
    }

    // Far outside processed pixels clamp to the original top-left corner.
    assert_eq!(transform.map_quad([[-1000.0, -1000.0]; 4]), [[0.0, 0.0]; 4]);
    // Reversed and non-finite boxes stay finite and ordered.
    let reversed = transform.map_bbox([inner[2], inner[3], inner[0], inner[1]]);
    assert_inside(reversed, 100, 80, 0.0, "reversed bbox");
    let nan_box = transform.map_bbox([f64::NAN, 0.0, 10.0, 10.0]);
    assert!(nan_box.iter().all(|value| value.is_finite()), "{nan_box:?}");
}

#[test]
fn ocr_options_default_enables_preprocessing() {
    assert!(OcrOptions::default().preprocessing);
    assert!(
        !OcrOptions {
            preprocessing: false
        }
        .preprocessing
    );
}

#[test]
fn preprocess_upright_clean_image_is_identity() {
    let img = load("ocr_upright.png");
    let original = img.clone();
    let result: PreprocessResult = preprocess_scan(&img);
    assert_eq!(img.as_raw(), original.as_raw());
    assert_eq!(result.image.dimensions(), img.dimensions());
    assert_eq!(result.image.as_raw(), img.as_raw());
    assert!(result.to_original.is_identity());
    assert_eq!(result.to_original.angle_deg(), 0.0);
    assert_eq!(result.to_original.scale(), 1.0);
    assert_eq!(
        result.to_original.map_bbox([10.0, 20.0, 300.0, 100.0]),
        [10.0, 20.0, 300.0, 100.0]
    );
    assert_eq!(result.to_original.map_angle(0.0), 0.0);
}

#[test]
fn preprocess_inverted_light_on_dark_image_is_not_blown_out() {
    let upright = load("ocr_upright.png");
    let (w, h) = upright.dimensions();
    // Inverted RGB: light strokes on a dark background (inverted scan or dark
    // slide). Illumination normalization must not erase the light text.
    let inverted = RgbImage::from_fn(w, h, |x, y| {
        let pixel = upright.get_pixel(x, y);
        Rgb([255 - pixel[0], 255 - pixel[1], 255 - pixel[2]])
    });
    let result = preprocess_scan(&inverted);
    assert_eq!(result.image.dimensions(), inverted.dimensions());
    assert_eq!(
        result.image.as_raw(),
        inverted.as_raw(),
        "dark-background page must be returned unchanged"
    );
    assert!(result.to_original.is_identity());
    let dark_pixels = inverted.pixels().filter(|p| rgb_luma(p) < 40).count();
    let bright_pixels = result.image.pixels().filter(|p| rgb_luma(p) > 230).count();
    assert!(
        dark_pixels > (w * h) as usize / 2,
        "inverted control should be mostly dark"
    );
    assert!(
        bright_pixels > 1_000,
        "light strokes must survive preprocessing ({bright_pixels} bright px)"
    );
}

#[test]
fn preprocess_dark_background_with_gradient_and_light_text_is_identity() {
    // Dark gradient slide with bright text bars: dividing by the dark local
    // background would clip both background and strokes to white.
    let (w, h) = (600u32, 240u32);
    let mut img = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let background = 25 + (85 * x / (w - 1)) as u8;
            let value = if (60..80).contains(&y) || (150..170).contains(&y) {
                240
            } else {
                background
            };
            img.put_pixel(x, y, Rgb([value, value, value]));
        }
    }
    let result = preprocess_scan(&img);
    assert!(result.to_original.is_identity());
    assert_eq!(result.image.as_raw(), img.as_raw());
    assert_eq!(result.image.get_pixel(10, 10)[0], img.get_pixel(10, 10)[0]);
    assert_eq!(result.image.get_pixel(300, 70)[0], 240);
    assert!(result.image.get_pixel(590, 120)[0] < 120);
}

#[test]
fn preprocess_skew_shadow_deskews_and_maps_back_to_original() {
    let img = load("ocr_skew_shadow.png");
    let (w, h) = img.dimensions();
    let original = img.clone();
    let result = preprocess_scan(&img);
    assert_eq!(img.as_raw(), original.as_raw(), "input must not be mutated");
    let transform = &result.to_original;
    assert!(!transform.is_identity());
    let angle = transform.angle_deg();
    assert!(
        (2.5..=5.5).contains(&angle),
        "expected ~4 degree deskew, got {angle}"
    );
    assert!(transform.scale() >= 1.0);
    let (pw, ph) = result.image.dimensions();
    assert_ne!((pw, ph), (w, h));
    assert_eq!(transform.processed_dimensions(), (pw, ph));

    // The normalized page keeps dark ink on a bright, flattened background.
    let min_channel = result
        .image
        .pixels()
        .map(|pixel| pixel[0].min(pixel[1]).min(pixel[2]))
        .min()
        .unwrap();
    assert!(min_channel < 90, "min channel {min_channel}");
    let corner_in = img.get_pixel(w - 4, h - 4)[0];
    let corner_out = result.image.get_pixel(pw - 4, ph - 4)[0];
    assert!(
        corner_in < 190,
        "fixture corner {corner_in} should be shaded"
    );
    assert!(corner_out > 220, "normalized corner {corner_out}");

    let mapped = transform.map_bbox([
        pw as f64 * 0.2,
        ph as f64 * 0.1,
        pw as f64 * 0.8,
        ph as f64 * 0.9,
    ]);
    assert_inside(mapped, w, h, 0.0, "mapped bbox");
    let quad = transform.map_quad([
        [0.0, 0.0],
        [pw as f64, 0.0],
        [pw as f64, ph as f64],
        [0.0, ph as f64],
    ]);
    for point in quad {
        assert!(point[0] >= 0.0 && point[0] <= w as f64);
        assert!(point[1] >= 0.0 && point[1] <= h as f64);
    }
    let center = transform.map_point([pw as f64 / 2.0, ph as f64 / 2.0]);
    assert_close_point(center, [w as f64 / 2.0, h as f64 / 2.0], 1e-6);
    let mapped_angle = transform.map_angle(0.0);
    assert!(
        (2.5..=5.5).contains(&mapped_angle),
        "mapped angle {mapped_angle}"
    );
}

#[test]
fn preprocess_lowdpi_upscales_with_inverse_scale() {
    let img = load("ocr_lowdpi.png");
    let (w, h) = img.dimensions();
    let result = preprocess_scan(&img);
    let transform = &result.to_original;
    assert!(!transform.is_identity());
    assert!(transform.scale() > 1.5, "scale {}", transform.scale());
    assert_eq!(transform.angle_deg(), 0.0);
    let (pw, ph) = result.image.dimensions();
    assert_eq!(transform.processed_dimensions(), (pw, ph));
    assert!(pw > w * 16 / 10 && ph > h * 16 / 10);
    assert!(pw.max(ph) <= 2500);

    let bbox = transform.map_bbox([0.0, 0.0, pw as f64, ph as f64]);
    for (actual, expected) in bbox.iter().zip([0.0, 0.0, w as f64, h as f64]) {
        assert!((actual - expected).abs() < 0.75, "{bbox:?}");
    }
    let center = transform.map_point([pw as f64 / 2.0, ph as f64 / 2.0]);
    assert!((center[0] - w as f64 / 2.0).abs() < 0.5);
    assert!((center[1] - h as f64 / 2.0).abs() < 0.5);
    let corner = transform.map_point([pw as f64, ph as f64]);
    assert!((corner[0] - w as f64).abs() < 1.5);
    assert!((corner[1] - h as f64).abs() < 1.5);
    let min_channel = result.image.pixels().map(|pixel| pixel[0]).min().unwrap();
    assert!(min_channel < 80, "min channel {min_channel}");
}

#[test]
fn preprocess_upscale_respects_long_side_cap() {
    // 2000x300 white page with 6 px tall dark bars every 34 rows: the
    // estimated line height is far below 20 px, so upscaling is capped at a
    // 2500 px long side.
    let mut img = RgbImage::from_pixel(2000, 300, Rgb([255, 255, 255]));
    for band in 0..8u32 {
        let y0 = 10 + band * 34;
        for y in y0..y0 + 6 {
            for x in 100..1800 {
                img.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
    }
    let result = preprocess_scan(&img);
    let transform = &result.to_original;
    assert!(!transform.is_identity());
    assert!(transform.scale() > 1.0);
    assert!(transform.scale() <= 1.26, "scale {}", transform.scale());
    let (w, h) = result.image.dimensions();
    assert_eq!(w.max(h), 2500);
    assert_eq!(h, 375);
}

#[test]
fn preprocess_denoises_grainy_image() {
    // Deterministic pseudo-random grain over a white page with two 20 px
    // dark bars; grain is removed by the light median denoiser.
    let (w, h) = (320u32, 160u32);
    let mut img = RgbImage::new(w, h);
    let mut state = 0x1234_5678u32;
    for y in 0..h {
        for x in 0..w {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let delta = ((state >> 16) % 61) as i32 - 30;
            let base = if (20..40).contains(&y) || (70..90).contains(&y) {
                10
            } else {
                210
            };
            let value = (base + delta).clamp(0, 255) as u8;
            img.put_pixel(x, y, Rgb([value, value, value]));
        }
    }
    let result = preprocess_scan(&img);
    assert_eq!(result.image.dimensions(), img.dimensions());
    assert!(result.to_original.is_identity());
    assert_ne!(result.image.as_raw(), img.as_raw());

    let mean_horizontal_diff = |image: &RgbImage| -> f64 {
        let mut sum = 0u64;
        let mut count = 0u64;
        for y in 0..image.height() {
            for x in 0..image.width() - 1 {
                let a = image.get_pixel(x, y)[0] as i32;
                let b = image.get_pixel(x + 1, y)[0] as i32;
                sum += (a - b).unsigned_abs() as u64;
                count += 1;
            }
        }
        sum as f64 / count as f64
    };
    let before = mean_horizontal_diff(&img);
    let after = mean_horizontal_diff(&result.image);
    assert!(
        after < before * 0.6,
        "denoise should reduce grain: before {before}, after {after}"
    );
    // Dark bars remain dark and the background remains bright.
    assert!(result.image.get_pixel(160, 30)[0] < 80);
    assert!(result.image.get_pixel(160, 55)[0] > 170);
    // A non-identity geometry is not reported for pure denoising.
    assert_eq!(result.to_original.angle_deg(), 0.0);
    assert_eq!(result.to_original.scale(), 1.0);
}

#[test]
fn ocr_engine_reads_upright_control_with_zero_angle() {
    let Some(engine) = engine() else {
        eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
        return;
    };
    let img = load("ocr_upright.png");
    let (w, h) = img.dimensions();
    let before = img.as_raw().clone();
    let lines = engine.lines(&img).unwrap();
    assert_eq!(img.as_raw(), &before, "engine.lines must not mutate input");
    let text = joined_text(&lines);
    assert!(text.contains("Annual"), "{text}");
    assert!(text.contains("Invoice"), "{text}");
    assert!(
        lines.iter().all(|line| line.angle == 0.0),
        "upright control must keep zero angle: {lines:?}"
    );
    let avg = lines.iter().map(|line| line.confidence as f64).sum::<f64>() / lines.len() as f64;
    assert!(avg > 0.8, "avg confidence {avg}");
    for line in &lines {
        assert_inside(line.bbox, w, h, 0.5, &line.text);
        for point in line.quad {
            assert!(point[0] >= -0.5 && point[0] <= w as f64 + 0.5);
            assert!(point[1] >= -0.5 && point[1] <= h as f64 + 0.5);
        }
    }
}

#[test]
fn ocr_engine_reads_lowdpi_with_boxes_in_original_coordinates() {
    let Some(engine) = engine() else {
        eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
        return;
    };
    let img = load("ocr_lowdpi.png");
    let (w, h) = img.dimensions();
    let lines = engine.lines(&img).unwrap();
    let text = joined_text(&lines);
    assert!(text.contains("Annual"), "{text}");
    assert!(text.contains("Invoice"), "{text}");
    for line in &lines {
        assert_inside(line.bbox, w, h, 1.0, &line.text);
        // Boxes are in original pixels, not upscaled pixels.
        assert!(
            line.bbox[3] - line.bbox[1] < 24.0,
            "line height should stay in original pixels: {:?}",
            line.bbox
        );
        for point in line.quad {
            assert!(point[0] >= -1.0 && point[0] <= w as f64 + 1.0);
            assert!(point[1] >= -1.0 && point[1] <= h as f64 + 1.0);
        }
    }

    // Preprocessing can be disabled explicitly for raw comparisons.
    let raw = engine
        .lines_with_options(
            &img,
            &OcrOptions {
                preprocessing: false,
            },
        )
        .unwrap();
    for line in &raw {
        assert_inside(line.bbox, w, h, 1.0, &line.text);
    }
}

#[test]
fn ocr_engine_reads_skew_shadow_with_mapped_boxes_and_angle() {
    let Some(engine) = engine() else {
        eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
        return;
    };
    let img = load("ocr_skew_shadow.png");
    let (w, h) = img.dimensions();
    let cloned = img.clone();
    let lines = engine.lines(&img).unwrap();
    assert_eq!(img.as_raw(), cloned.as_raw());
    let text = joined_text(&lines);
    assert!(text.contains("Annual"), "{text}");
    assert!(text.contains("Invoice"), "{text}");
    let avg = lines.iter().map(|line| line.confidence as f64).sum::<f64>() / lines.len() as f64;
    assert!(avg > 0.6, "avg confidence {avg}");
    for line in &lines {
        assert_inside(line.bbox, w, h, 1.0, &line.text);
        for point in line.quad {
            assert!(point[0] >= -1.0 && point[0] <= w as f64 + 1.0);
            assert!(point[1] >= -1.0 && point[1] <= h as f64 + 1.0);
        }
    }
    // The reported angle accounts for the ~4 degree deskew relative to the
    // original input image.
    assert!(
        lines
            .iter()
            .any(|line| line.angle > 2.0 && line.angle < 6.0),
        "expected mapped deskew angle, got {:?}",
        lines.iter().map(|line| line.angle).collect::<Vec<_>>()
    );
    let annual = lines
        .iter()
        .find(|line| line.text.contains("Annual"))
        .expect("Annual line");
    assert!(
        annual.bbox[2] - annual.bbox[0] > 120.0,
        "Annual line width in original pixels: {:?}",
        annual.bbox
    );
}
