use std::path::PathBuf;
use unidoc_pdf::{PdfDoc, PdfError};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn shared_extraction_types_are_publicly_reexported() {
    fn same_char(value: unidoc_types::PdfChar) -> unidoc_pdf::PdfChar {
        value
    }
    fn same_primitive(value: unidoc_types::GraphicPrimitive) -> unidoc_pdf::GraphicPrimitive {
        value
    }
    fn same_kind(value: unidoc_types::GraphicKind) -> unidoc_pdf::GraphicKind {
        value
    }
    fn same_image(value: unidoc_types::ExtractedImage) -> unidoc_pdf::ExtractedImage {
        value
    }
    let _: fn(unidoc_types::PdfChar) -> unidoc_pdf::PdfChar = same_char;
    let _: fn(unidoc_types::GraphicPrimitive) -> unidoc_pdf::GraphicPrimitive = same_primitive;
    let _: fn(unidoc_types::GraphicKind) -> unidoc_pdf::GraphicKind = same_kind;
    let _: fn(unidoc_types::ExtractedImage) -> unidoc_pdf::ExtractedImage = same_image;
}

#[test]
fn reads_metadata_sizes_chars_and_fonts() {
    let pdf = PdfDoc::open(&fixture("quarterly-review.pdf")).unwrap();
    assert_eq!(pdf.page_count(), 3);
    assert_eq!(pdf.title(), "Quarterly Operations Review");
    let (w, h) = pdf.page_size(0).unwrap();
    assert!((w - 595.28).abs() < 0.5 && (h - 841.89).abs() < 0.5);
    let chars = pdf.chars(0).unwrap();
    assert!(chars.len() >= 590, "chars={}", chars.len());
    let q = chars
        .iter()
        .find(|c| c.text == "Q" && c.font_size > 19.0)
        .unwrap();
    // Loose glyph boxes preserve font ascent/descent so lines/baselines align
    // with PDF geometry instead of tight ink extents.
    assert!(
        (q.bbox[0] - 62.69).abs() < 1.5 && (q.bbox[1] - 64.59).abs() < 1.5,
        "Q bbox: {q:?}"
    );
    assert!(q.bold, "Helvetica-Bold must be bold: {q:?}");
    assert_eq!(q.color, "#000000");
    assert!(chars.iter().any(|c| c.font_name.contains("ZapfDingbats")));
}

#[test]
fn scan_fixture_has_no_text_layer_and_renders() {
    let pdf = PdfDoc::open(&fixture("corpus/05_scan_cyrillic.pdf")).unwrap();
    let chars = pdf.chars(0).unwrap();
    assert!(chars.iter().filter(|c| !c.text.trim().is_empty()).count() < 10);
    let img = pdf.render(0, 72.0).unwrap();
    assert!((img.width() as i32 - 595).abs() <= 1);
    assert!((img.height() as i32 - 842).abs() <= 1);
    assert!(img.pixels().any(|p| p.0 != [255, 255, 255]));
}

#[test]
fn corrupt_or_missing_pdf_returns_error() {
    let missing = PdfDoc::open(&fixture("no-such.pdf"));
    assert!(matches!(
        missing,
        Err(PdfError::Io(_)) | Err(PdfError::Open(_))
    ));
    let dir = std::env::temp_dir().join("unidoc-corrupt.pdf");
    std::fs::write(&dir, b"not a pdf").unwrap();
    assert!(matches!(PdfDoc::open(&dir), Err(PdfError::Open(_))));
    let _ = std::fs::remove_file(&dir);
    let empty = std::env::temp_dir().join("unidoc-empty.pdf");
    std::fs::write(&empty, b"").unwrap();
    assert!(matches!(PdfDoc::open(&empty), Err(PdfError::Open(_))));
    let _ = std::fs::remove_file(empty);
}

#[test]
fn reads_titles_of_corpus_fixtures() {
    // Generated reportlab fixture metadata carries a Title entry.
    let pdf = PdfDoc::open(&fixture("corpus/01_digital_report.pdf")).unwrap();
    assert_eq!(pdf.title(), "Annual Service Report");
    let scan = PdfDoc::open(&fixture("corpus/05_scan_cyrillic.pdf")).unwrap();
    assert_eq!(scan.title(), "05_scan_cyrillic");
}

#[test]
fn page_and_render_index_are_bounds_checked() {
    let pdf = PdfDoc::open(&fixture("quarterly-review.pdf")).unwrap();
    assert!(matches!(pdf.page_size(3), Err(PdfError::Page(_))));
    assert!(matches!(pdf.chars(3), Err(PdfError::Page(_))));
    assert!(matches!(pdf.render(3, 72.0), Err(PdfError::Page(_))));
    assert!(matches!(pdf.page_size(usize::MAX), Err(PdfError::Page(_))));
    assert!(matches!(pdf.render(0, 0.0), Err(PdfError::Render(_))));
    assert!(matches!(pdf.render(0, f32::NAN), Err(PdfError::Render(_))));
}

#[test]
fn corpus_fixtures_open_and_expose_text_and_page_sizes() {
    let corpus = fixture("corpus");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&corpus)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "pdf"))
        .collect();
    paths.sort();
    assert_eq!(paths.len(), 7, "expected 7 corpus PDFs: {paths:?}");
    for path in paths {
        let pdf = PdfDoc::open(&path).unwrap_or_else(|err| panic!("{path:?}: {err}"));
        assert!(pdf.page_count() >= 1, "{path:?}");
        let (w, h) = pdf.page_size(0).unwrap();
        assert!(w > 100.0 && h > 100.0, "{path:?}: {w}x{h}");
        let chars = pdf.chars(0).unwrap();
        assert!(chars
            .iter()
            .all(|c| c.bbox[2] >= c.bbox[0] && c.bbox[3] >= c.bbox[1]));
        assert!(chars
            .iter()
            .all(|c| c.color.starts_with('#') && c.color.len() == 7));
    }
}

#[test]
fn rotated_landscape_page_uses_raw_upright_coordinate_space() {
    let pdf = PdfDoc::open(&fixture("rotated_landscape.pdf")).unwrap();
    let (width, height) = pdf.page_size(0).unwrap();
    assert!(
        (width - 595.32).abs() < 0.5 && (height - 419.52).abs() < 0.5,
        "page size {width}x{height}"
    );
    let chars = pdf.chars(0).unwrap();
    let lead = chars
        .iter()
        .find(|ch| ch.text == "L")
        .expect("heading L missing");
    assert!(
        lead.bbox[0] > 60.0 && lead.bbox[0] < 80.0,
        "{:?}",
        lead.bbox
    );
    assert!(
        lead.bbox[1] > 45.0 && lead.bbox[1] < 70.0,
        "{:?}",
        lead.bbox
    );
    assert!(!lead.rotated);
    let text: String = chars.iter().map(|ch| ch.text.as_str()).collect();
    assert!(text.contains("LANDSCAPE RAW"), "{text:?}");
    let rendered = pdf.render(0, 72.0).unwrap();
    assert!(
        (rendered.width() as i32 - 595).abs() <= 1,
        "{}",
        rendered.width()
    );
    assert!(
        (rendered.height() as i32 - 420).abs() <= 1,
        "{}",
        rendered.height()
    );
}

#[test]
fn rotated_display_page_uses_display_upright_coordinate_space() {
    let pdf = PdfDoc::open(&fixture("rotated_display.pdf")).unwrap();
    let (width, height) = pdf.page_size(0).unwrap();
    assert!(
        (width - 419.52).abs() < 0.5 && (height - 595.32).abs() < 0.5,
        "page size {width}x{height}"
    );
    let chars = pdf.chars(0).unwrap();
    let lead = chars
        .iter()
        .find(|ch| ch.text == "U")
        .expect("heading U missing");
    assert!(
        lead.bbox[0] > 40.0 && lead.bbox[0] < 65.0,
        "{:?}",
        lead.bbox
    );
    assert!(
        lead.bbox[1] > 35.0 && lead.bbox[1] < 65.0,
        "{:?}",
        lead.bbox
    );
    assert!(
        !lead.rotated,
        "display text must be upright after rotation: {lead:?}"
    );
    let text: String = chars.iter().map(|ch| ch.text.as_str()).collect();
    assert!(text.contains("UPRIGHT DISPLAY"), "{text:?}");
    let rendered = pdf.render(0, 72.0).unwrap();
    assert!(
        (rendered.width() as i32 - 420).abs() <= 1,
        "{}",
        rendered.width()
    );
    assert!(
        (rendered.height() as i32 - 595).abs() <= 1,
        "{}",
        rendered.height()
    );
}

#[test]
fn transparent_smask_image_is_composited_onto_white() {
    let pdf = PdfDoc::open(&fixture("transparent_smask.pdf")).unwrap();
    let images = pdf.images(0).unwrap();
    assert_eq!(images.len(), 1, "{images:?}");
    let decoded = image::load_from_memory(&images[0].png)
        .expect("PNG decode")
        .to_rgb8();
    let corner = decoded.get_pixel(0, 0).0;
    assert!(
        corner.iter().all(|&value| value > 245),
        "transparent corner stayed dark: {corner:?}"
    );
    let center = decoded
        .get_pixel(decoded.width() / 2, decoded.height() / 2)
        .0;
    assert!(
        center[0] > 150 && center[1] < 90 && center[2] < 90,
        "center lost the red square: {center:?}"
    );
    let text: String = pdf
        .chars(0)
        .unwrap()
        .iter()
        .map(|ch| ch.text.as_str())
        .collect();
    assert!(text.trim().is_empty());
}
