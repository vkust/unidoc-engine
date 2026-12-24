use std::path::PathBuf;

use unidoc_engine::{a4_layout, parse_file, parse_image, EngineError, ParseOptions};
use unidoc_model::{BlockKind, Document};

fn img(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name)
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn models_ready() -> bool {
    std::env::var_os("UNIDOC_MODELS_DIR")
        .map(PathBuf::from)
        .map(|p| p.join("manifest.json").exists())
        .unwrap_or(false)
}

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn join_text(doc: &Document) -> String {
    doc.pages
        .iter()
        .flat_map(|p| p.blocks.iter())
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a4_layout_landscape_and_portrait() {
    let (pw, ph, b) = a4_layout(800, 500);
    assert!((pw - 841.89).abs() < 0.02 && (ph - 595.28).abs() < 0.02);
    assert!((b[0] - 18.0).abs() < 0.02 && (b[2] - 823.89).abs() < 0.02);
    assert!(((b[3] - b[1]) - 503.68).abs() < 0.5);
    let (pw2, ph2, b2) = a4_layout(500, 800);
    assert!((pw2 - 595.28).abs() < 0.02 && (ph2 - 841.89).abs() < 0.02);
    assert!((b2[1] - 18.0).abs() < 0.02 && (b2[3] - 823.89).abs() < 0.02);
    assert!(((b2[2] - b2[0]) - 503.68).abs() < 0.5);
}

#[test]
fn test_image_without_ocr_falls_back_to_picture() {
    let path = img("sample.png");
    let doc = parse_image(
        &path,
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(doc.scanned && doc.title.is_empty());
    assert_eq!(doc.engine, "unidoc");
    assert_eq!(doc.source, path.to_string_lossy());
    assert_eq!(doc.pages.len(), 1);
    let (pw, ph, content) = a4_layout(40, 20);
    assert!((doc.pages[0].width - pw).abs() < 0.01 && (doc.pages[0].height - ph).abs() < 0.01);
    assert_eq!(doc.pages[0].number, 1);
    assert!(doc.pages[0].furniture.is_empty());
    assert!(doc.pages[0].background.is_none());
    let b = &doc.pages[0].blocks[0];
    assert_eq!(b.kind, BlockKind::Image);
    assert_eq!(b.bbox, content);
    assert!(!b.ocr_line);
    let a = b.image.as_ref().unwrap();
    assert_eq!((a.ext.as_str(), a.width, a.height), ("png", 40, 20));
    assert_eq!(a.data, std::fs::read(&path).unwrap());
}

#[test]
fn test_opaque_jpeg_keeps_original_bytes() {
    let path = img("sample.jpg");
    let doc = parse_image(
        &path,
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    let b = &doc.pages[0].blocks[0];
    assert_eq!(b.kind, BlockKind::Image);
    assert_eq!(b.bbox, a4_layout(40, 20).2);
    let a = b.image.as_ref().unwrap();
    assert_eq!((a.ext.as_str(), a.width, a.height), ("jpg", 40, 20));
    assert_eq!(a.data, std::fs::read(&path).unwrap());
}

#[test]
fn test_transparent_png_is_flattened_and_reencoded() {
    let doc = parse_image(
        &img("alpha.png"),
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    let b = &doc.pages[0].blocks[0];
    assert_eq!(b.bbox, a4_layout(20, 10).2);
    let a = b.image.as_ref().unwrap();
    assert_eq!((a.ext.as_str(), a.width, a.height), ("png", 20, 10));
    let decoded = image::load_from_memory(&a.data).unwrap().to_rgb8();
    assert_eq!(decoded.get_pixel(15, 5).0, [255, 255, 255]);
    assert_eq!(decoded.get_pixel(3, 5).0, [255, 0, 0]);
}

#[test]
fn test_multipage_tiff_pages() {
    let doc = parse_image(
        &img("multi.tiff"),
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(doc.scanned);
    assert_eq!(doc.pages.len(), 2);
    for (index, p) in doc.pages.iter().enumerate() {
        assert_eq!(p.number, index + 1);
        assert!(p.background.is_none());
        assert_eq!(p.blocks.len(), 1);
        assert_eq!(p.blocks[0].kind, BlockKind::Image);
        assert_eq!(p.blocks[0].bbox, a4_layout(30, 20).2);
        let a = p.blocks[0].image.as_ref().unwrap();
        assert_eq!((a.ext.as_str(), a.width, a.height), ("png", 30, 20));
        let decoded = image::load_from_memory(&a.data).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (30, 20));
    }
    assert_ne!(
        doc.pages[0].blocks[0].image.as_ref().unwrap().data,
        doc.pages[1].blocks[0].image.as_ref().unwrap().data
    );
}

#[test]
fn test_gif_frames_become_pages() {
    let doc = parse_image(
        &img("multi.gif"),
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert_eq!(doc.pages.len(), 2);
    for p in &doc.pages {
        assert_eq!(p.blocks.len(), 1);
        let a = p.blocks[0].image.as_ref().unwrap();
        assert!((a.ext.as_str(), a.width, a.height) == ("png", 30, 20));
        assert!(a.data.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}

#[test]
fn test_exif_rotated_jpeg_fallback() {
    let doc = parse_image(
        &img("rotated_exif.jpg"),
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    let (pw, ph, content) = a4_layout(20, 40);
    assert!((doc.pages[0].width - pw).abs() < 0.01 && (doc.pages[0].height - ph).abs() < 0.01);
    assert_eq!(doc.pages[0].blocks[0].bbox, content);
    let a = doc.pages[0].blocks[0].image.as_ref().unwrap();
    assert_eq!((a.ext.as_str(), a.width, a.height), ("png", 20, 40));
    let decoded = image::load_from_memory(&a.data).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (20, 40));
}

#[test]
fn test_image_with_text_returns_blocks_not_picture() {
    if !models_ready() {
        eprintln!("skip: models not set");
        return;
    }
    let pdf = unidoc_pdf::PdfDoc::open(&fixture("corpus/05_scan_cyrillic.pdf")).unwrap();
    let png_path = std::env::temp_dir().join(format!("unidoc-scan-ru-{}.png", std::process::id()));
    pdf.render(0, 200.0).unwrap().save(&png_path).unwrap();
    let doc = parse_image(&png_path, &ParseOptions::default()).unwrap();
    assert!(doc.scanned);
    assert!(doc.pages[0]
        .blocks
        .iter()
        .all(|b| b.kind != BlockKind::Image));
    let text = join_text(&doc);
    assert!(text.contains("Отчёт"), "{text}");
    assert!(doc.pages[0].background.is_none());
    let _ = std::fs::remove_file(png_path);
}

#[test]
fn test_image_without_text_falls_back_to_picture_with_ocr_enabled() {
    if !models_ready() {
        eprintln!("skip: models not set");
        return;
    }
    let doc = parse_image(&img("alpha.png"), &ParseOptions::default()).unwrap();
    assert!(doc.scanned);
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.pages[0].blocks.len(), 1);
    assert_eq!(doc.pages[0].blocks[0].kind, BlockKind::Image);
    let b = &doc.pages[0].blocks[0];
    assert_eq!(b.bbox, a4_layout(20, 10).2);
    let a = b.image.as_ref().unwrap();
    assert_eq!((a.ext.as_str(), a.width, a.height), ("png", 20, 10));
    let decoded = image::load_from_memory(&a.data).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (20, 10));
    assert!(doc.pages[0].background.is_none());
}

#[test]
fn test_corrupt_image_is_input_error_without_models_hint() {
    let err = parse_image(&img("corrupt.png"), &ParseOptions::default()).unwrap_err();
    assert!(matches!(err, EngineError::Input(_)), "{err:?}");
    let message = err.to_string();
    assert!(message.starts_with("cannot read image:"), "{message}");
    assert!(
        !message.contains("fetch_models.py") && !message.contains("UNIDOC_MODELS_DIR"),
        "image decode error must not mention OCR models: {message}"
    );
}

#[test]
fn test_image_ocr_without_models_is_clear_error_even_without_text() {
    let empty = empty_dir("unidoc-empty-models-image-task13");
    let err = parse_image(
        &img("alpha.png"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            ..ParseOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, EngineError::Ocr(_)), "{err:?}");
    let message = err.to_string();
    assert!(
        message.contains("fetch_models.py") || message.contains("UNIDOC_MODELS_DIR"),
        "{message}"
    );
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn parse_file_routes_images_by_extension_and_magic() {
    let dir = empty_dir(&format!("unidoc-parse-image-{}", std::process::id()));
    let bytes = std::fs::read(img("sample.png")).unwrap();
    let opts = ParseOptions {
        ocr_enabled: false,
        ..ParseOptions::default()
    };

    let upper = dir.join("PHOTO.PNG");
    std::fs::write(&upper, &bytes).unwrap();
    let doc = parse_file(&upper, &opts).unwrap();
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.pages[0].blocks[0].kind, BlockKind::Image);
    assert_eq!(doc.pages[0].blocks[0].image.as_ref().unwrap().data, bytes);

    let sniffed = dir.join("photo.bin");
    std::fs::write(&sniffed, &bytes).unwrap();
    let doc = parse_file(&sniffed, &opts).unwrap();
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.pages[0].blocks[0].kind, BlockKind::Image);
    assert_eq!(doc.pages[0].blocks[0].image.as_ref().unwrap().data, bytes);

    let garbage = dir.join("garbage.png");
    std::fs::write(&garbage, b"not an image").unwrap();
    assert!(matches!(
        parse_file(&garbage, &opts),
        Err(EngineError::Input(_))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_image_reports_missing_file_as_input_error() {
    let missing = img("does-not-exist.png");
    let err = parse_image(
        &missing,
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, EngineError::Input(_)), "{err:?}");
    assert!(err.to_string().starts_with("cannot read image:"));
}

#[test]
fn image_document_serializes_to_contract() {
    let doc = parse_image(
        &img("sample.png"),
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    let value = serde_json::to_value(&doc).unwrap();
    assert_eq!(value["schema"], "pdftoall-document/1");
    assert_eq!(value["engine"], "unidoc");
    assert_eq!(value["scanned"], true);
    assert!(value.get("title").is_none(), "empty title is omitted");
    assert_eq!(value["pages"][0]["number"], 1);
    assert_eq!(value["pages"][0]["blocks"][0]["kind"], "image");
    assert!(value["pages"][0]["blocks"][0]["image"]["data_b64"]
        .as_str()
        .is_some());
    assert!(value["pages"][0]["blocks"][0].get("ocr_line").is_none());
}
