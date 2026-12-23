use std::path::PathBuf;

use unidoc_ocr::decode_image_file;
use unidoc_ocr::OcrError;

fn img(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name)
}

#[test]
fn decodes_common_formats_and_preserves_original_bytes() {
    for (name, w, h) in [
        ("sample.png", 40, 20),
        ("sample.jpg", 40, 20),
        ("sample.webp", 30, 20),
        ("sample.bmp", 30, 20),
    ] {
        let frames = decode_image_file(&img(name)).unwrap();
        assert_eq!(frames.len(), 1, "{name}");
        assert_eq!(
            (frames[0].rgb.width(), frames[0].rgb.height()),
            (w, h),
            "{name}"
        );
        if name.ends_with(".png") || name.ends_with(".jpg") {
            let original = frames[0].original.as_ref().unwrap();
            assert_eq!(original.bytes, std::fs::read(img(name)).unwrap(), "{name}");
            let expected_ext = if name.ends_with(".jpg") { "jpg" } else { "png" };
            assert_eq!(original.ext, expected_ext, "{name}");
        } else {
            assert!(frames[0].original.is_none(), "{name}");
        }
    }
}

#[test]
fn exif_orientation_is_applied_and_original_dropped() {
    let frames = decode_image_file(&img("rotated_exif.jpg")).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!((frames[0].rgb.width(), frames[0].rgb.height()), (20, 40));
    assert!(frames[0].original.is_none());
    // Orientation 6 rotates 90 degrees clockwise: the stored left half
    // (red) ends up on top, the stored right half (blue) on the bottom.
    // JPEG is lossy, so allow codec error for the exact channel values.
    let top = frames[0].rgb.get_pixel(10, 5).0;
    assert!(
        top[0] > 200 && top[2] < 50,
        "top pixel {top:?} should be red"
    );
    let bottom = frames[0].rgb.get_pixel(10, 35).0;
    assert!(
        bottom[2] > 200 && bottom[0] < 50,
        "bottom pixel {bottom:?} should be blue"
    );
}

#[test]
fn transparent_png_flattens_onto_white() {
    let frames = decode_image_file(&img("alpha.png")).unwrap();
    let p = frames[0].rgb.get_pixel(15, 5);
    assert_eq!(p.0, [255, 255, 255]);
    assert!(frames[0].original.is_none());
    assert_eq!(frames[0].rgb.get_pixel(3, 5).0, [255, 0, 0]);
}

#[test]
fn multipage_tiff_and_gif_decode_all_frames() {
    let tiff = decode_image_file(&img("multi.tiff")).unwrap();
    assert_eq!(tiff.len(), 2);
    assert_eq!((tiff[0].rgb.width(), tiff[0].rgb.height()), (30, 20));
    assert!(tiff.iter().all(|f| f.original.is_none()));
    assert_eq!(tiff[0].rgb.get_pixel(5, 5).0, [255, 0, 0]);
    assert_eq!(tiff[1].rgb.get_pixel(5, 5).0, [0, 0, 255]);

    let gif = decode_image_file(&img("multi.gif")).unwrap();
    assert_eq!(gif.len(), 2);
    assert_eq!((gif[0].rgb.width(), gif[0].rgb.height()), (30, 20));
    assert!(gif.iter().all(|f| f.original.is_none()));
    assert!(gif[0].rgb.get_pixel(5, 5).0[0] > 200);
    assert!(gif[1].rgb.get_pixel(5, 5).0[2] > 200);
}

#[test]
fn bilevel_group4_tiff_decodes_to_rgb() {
    // Group4 (standard office-scanner/fax bilevel TIFF), 13x7 so each row
    // has padding bits in the last byte that must be ignored.
    let frames = decode_image_file(&img("bilevel_group4.tiff")).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!((frames[0].rgb.width(), frames[0].rgb.height()), (13, 7));
    assert!(frames[0].original.is_none());
    for (x, y) in [(0u32, 0u32), (6, 0), (12, 0), (11, 2), (11, 6)] {
        assert_eq!(
            frames[0].rgb.get_pixel(x, y).0,
            [255, 255, 255],
            "white at {x},{y}"
        );
    }
    for (x, y) in [(1u32, 1u32), (5, 5), (10, 2), (12, 6)] {
        assert_eq!(
            frames[0].rgb.get_pixel(x, y).0,
            [0, 0, 0],
            "black at {x},{y}"
        );
    }
}

#[test]
fn unsupported_tiff_variants_are_clear_errors() {
    // Group3/Fax3 compression and palette-indexed TIFF are not exposed by
    // the `tiff` crate; they must fail cleanly (no panic) with a clear
    // message pointing at the unsupported TIFF variant.
    for name in ["bilevel_group3.tiff", "palette.tiff"] {
        let err = decode_image_file(&img(name)).unwrap_err();
        assert!(matches!(err, OcrError::Image(_)), "{name}: {err}");
        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("unsupported") || msg.contains("palette"),
            "{name}: unexpected error: {msg}"
        );
    }
}

#[test]
fn corrupt_image_is_clear_error() {
    let err = decode_image_file(&img("corrupt.png")).unwrap_err();
    assert!(matches!(err, OcrError::Image(_)));
    assert!(err.to_string().contains("cannot read image"));
}
