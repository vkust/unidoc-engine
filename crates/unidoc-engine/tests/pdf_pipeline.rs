use std::path::PathBuf;
use unidoc_engine::{parse_file, parse_pdf, EngineError, ParseOptions, OCR_MIN_CHARS};
use unidoc_model::{BlockKind, Document};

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
fn join_text(doc: &Document) -> String {
    doc.pages
        .iter()
        .flat_map(|p| p.blocks.iter())
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn parses_sample_pdf_like_native() {
    let doc = parse_pdf(&fixture("quarterly-review.pdf"), &ParseOptions::default()).unwrap();
    assert_eq!(doc.engine, "unidoc");
    assert_eq!(doc.schema, "pdftoall-document/1");
    assert_eq!(doc.title, "Quarterly Operations Review");
    assert_eq!(doc.pages.len(), 3);
    assert!(!doc.scanned);
    let text = join_text(&doc);
    assert!(text.contains("Quarterly Operations Review") && text.contains("Highlights"));
    let tables: Vec<_> = doc
        .pages
        .iter()
        .flat_map(|p| p.blocks.iter())
        .filter(|b| b.kind == BlockKind::Table)
        .collect();
    assert_eq!(tables.len(), 2);
    assert!(doc
        .pages
        .iter()
        .flat_map(|p| p.blocks.iter())
        .all(|b| !b.ocr_line));
    assert!(doc.pages[0].background.is_some() || doc.pages[1].background.is_some());
}

#[test]
fn parses_tables_and_multicolumn_order() {
    let doc = parse_pdf(&fixture("corpus/03_tables.pdf"), &ParseOptions::default()).unwrap();
    let tables: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .collect();
    assert_eq!(tables.len(), 2);
    let rows0 = &tables[0].table.as_ref().unwrap().rows;
    assert_eq!(rows0[0], vec!["Quarter", "Revenue", "Costs", "Margin"]);
    for name in ["corpus/02_two_column.pdf", "corpus/07_three_column.pdf"] {
        let doc = parse_pdf(&fixture(name), &ParseOptions::default()).unwrap();
        let t = join_text(&doc);
        assert!(
            doc.pages[0]
                .blocks
                .iter()
                .all(|b| b.kind != BlockKind::Table),
            "{name}"
        );
        if name.contains("two_column") {
            let left = t.find("Field researchers").unwrap();
            let right = t.find("Retail managers").unwrap();
            assert!(left < right, "left column must come before right: {t}");
            assert!(
                t.find("Local coordinators").unwrap() < t.find("Market Notes").unwrap(),
                "{t}"
            );
        } else {
            let n = t.find("North Desk").unwrap();
            let c = t.find("Central Desk").unwrap();
            let coast = t.find("Coast Desk").unwrap();
            assert!(
                n < c && c < coast,
                "columns must be read left to right: {t}"
            );
        }
    }
}

#[test]
fn extracts_embedded_image_on_digital_page() {
    let doc = parse_pdf(&fixture("image_page.pdf"), &ParseOptions::default()).unwrap();
    let images: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Image)
        .collect();
    assert_eq!(images.len(), 1);
    let asset = images[0].image.as_ref().unwrap();
    assert!(asset.width >= 100 && asset.height >= 50);
    assert!(join_text(&doc).contains("Annual Service Report"));
}

#[test]
#[allow(clippy::assertions_on_constants)] // brief pins the public constant values
fn test_page_with_few_chars_goes_to_ocr() {
    assert!(OCR_MIN_CHARS == 40);
    assert!(11 < OCR_MIN_CHARS);
    let doc = parse_pdf(
        &fixture("corpus/05_scan_cyrillic.pdf"),
        &ParseOptions {
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(doc.scanned);
    assert_eq!(doc.pages[0].blocks.len(), 1);
    assert_eq!(doc.pages[0].blocks[0].kind, BlockKind::Image);
}

#[test]
fn test_scan_without_models_is_clear_error() {
    let empty = std::env::temp_dir().join("unidoc-empty-models-task12");
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();
    let err = parse_pdf(
        &fixture("corpus/05_scan_cyrillic.pdf"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            ..ParseOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, EngineError::Ocr(_)), "{err:?}");
    assert!(
        err.to_string().contains("fetch_models.py")
            || err.to_string().contains("UNIDOC_MODELS_DIR")
    );
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn test_encrypted_and_corrupt_pdf() {
    let err = parse_pdf(&fixture("encrypted.pdf"), &ParseOptions::default()).unwrap_err();
    assert!(matches!(err, EngineError::Input(_)), "{err:?}");
    assert!(err.to_string().to_lowercase().contains("pdf"));
    let bad = std::env::temp_dir().join("unidoc-bad-engine.pdf");
    std::fs::write(&bad, b"garbage").unwrap();
    assert!(matches!(
        parse_pdf(&bad, &ParseOptions::default()),
        Err(EngineError::Input(_))
    ));
    let _ = std::fs::remove_file(bad);
}

#[test]
fn full_page_background_image_keeps_text_and_tables() {
    let doc = parse_pdf(
        &fixture("full_page_image_text.pdf"),
        &ParseOptions::default(),
    )
    .unwrap();
    assert!(!doc.scanned);
    let text = join_text(&doc);
    assert!(
        text.contains("Searchable background report"),
        "text layer was erased: {text:?}"
    );
    assert!(
        text.contains("full-page background image must not erase"),
        "second text line missing: {text:?}"
    );
    let tables: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .collect();
    assert_eq!(tables.len(), 1, "table over background image was dropped");
    let table = tables[0].table.as_ref().unwrap();
    assert_eq!(table.rows[0], vec!["Region", "Value"]);
    assert_eq!(table.rows[1], vec!["North", "42"]);
    // The full-page image is a scan background, not a figure block.
    assert!(doc.pages[0]
        .blocks
        .iter()
        .all(|b| b.kind != BlockKind::Image));
}

#[test]
fn partial_scan_is_routed_to_ocr() {
    let empty = std::env::temp_dir().join("unidoc-empty-models-partial-scan");
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();
    let doc = parse_pdf(
        &fixture("partial_scan.pdf"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(doc.scanned, "partial scan must take the OCR path");
    assert_eq!(doc.pages.len(), 1);
    let page = &doc.pages[0];
    assert_eq!(page.blocks.len(), 1);
    assert_eq!(page.blocks[0].kind, BlockKind::Image);
    assert_eq!(page.blocks[0].bbox, [0.0, 0.0, page.width, page.height]);
    let asset = page.blocks[0].image.as_ref().unwrap();
    assert!(asset.width > 500 && asset.height > 500);

    // With OCR enabled and no models, the scan page must attempt OCR (and
    // report the missing models) instead of silently becoming digital.
    let err = parse_pdf(
        &fixture("partial_scan.pdf"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            ..ParseOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, EngineError::Ocr(_)), "{err:?}");
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn blank_and_short_digital_pages_stay_digital_without_models() {
    let empty = std::env::temp_dir().join("unidoc-empty-models-sparse-digital");
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();
    let doc = parse_pdf(
        &fixture("sparse_digital_report.pdf"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(
        !doc.scanned,
        "born-digital sparse/blank pages must not use OCR"
    );
    assert_eq!(doc.pages.len(), 3);
    assert!(join_text(&doc).contains("Digital report page one with plenty of body text"));
    assert!(
        doc.pages[1].blocks.is_empty(),
        "blank page must have no image block"
    );
    assert!(join_text(&doc).contains("Approved by: A. Clerk"));
    assert!(doc
        .pages
        .iter()
        .flat_map(|page| page.blocks.iter())
        .all(|block| block.kind != BlockKind::Image));
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn partial_figure_page_in_digital_document_stays_digital() {
    let doc = parse_pdf(
        &fixture("digital_with_partial_figure.pdf"),
        &ParseOptions::default(),
    )
    .unwrap();
    assert!(!doc.scanned);
    assert_eq!(doc.pages.len(), 2);
    assert!(join_text(&doc).contains("Digital page one with plenty of body text"));
    let page2 = &doc.pages[1];
    let images: Vec<_> = page2
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Image)
        .collect();
    assert_eq!(images.len(), 1);
    let bbox = images[0].bbox;
    let area = (bbox[2] - bbox[0]) * (bbox[3] - bbox[1]);
    let page_area = page2.width * page2.height;
    assert!(
        area > 0.25 * page_area && area < 0.75 * page_area,
        "expected partial figure bbox, got {bbox:?}"
    );
    assert!(images[0].image.is_some());
    assert!(
        join_text(&doc).contains("Figure 1. Partial schematic"),
        "short caption on a figure page must be preserved"
    );
}

#[test]
fn test_mixed_pdf_uses_ocr_only_for_scan_pages() {
    if !models_ready() {
        eprintln!("skip: models not set");
        return;
    }
    let doc = parse_file(&fixture("mixed.pdf"), &ParseOptions::default()).unwrap();
    assert_eq!(doc.pages.len(), 2);
    assert!(doc.scanned);
    assert!(join_text(&doc).contains("Annual Service Report"));
    assert!(doc.pages[0]
        .blocks
        .iter()
        .any(|b| b.kind == BlockKind::Table));
    assert!(doc.pages[1]
        .blocks
        .iter()
        .all(|b| b.kind != BlockKind::Image));
}

#[test]
fn test_ocr_scan_end_to_end() {
    if !models_ready() {
        eprintln!("skip: models not set");
        return;
    }
    let doc = parse_pdf(
        &fixture("corpus/05_scan_cyrillic.pdf"),
        &ParseOptions::default(),
    )
    .unwrap();
    assert!(doc.scanned);
    let t = join_text(&doc);
    assert!(t.contains("Отчёт"), "{t}");
    assert!(doc.pages[0]
        .blocks
        .iter()
        .any(|b| b.kind == BlockKind::Table));
    assert!(doc.pages[0].blocks.iter().all(|b| !b.ocr_line));
}

#[test]
fn encrypted_pdf_error_explains_password() {
    let err = parse_pdf(&fixture("encrypted.pdf"), &ParseOptions::default()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "PDF is password-protected; remove the password and try again"
    );
}

#[test]
fn test_scan_without_ocr_keeps_page_image() {
    let empty = std::env::temp_dir().join("unidoc-empty-models-no-ocr-task12");
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();
    let doc = parse_pdf(
        &fixture("corpus/05_scan_cyrillic.pdf"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            ocr_enabled: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(doc.scanned);
    assert_eq!(doc.pages.len(), 1);
    let page = &doc.pages[0];
    assert_eq!(page.blocks.len(), 1);
    let block = &page.blocks[0];
    assert_eq!(block.kind, BlockKind::Image);
    assert_eq!(block.bbox, [0.0, 0.0, page.width, page.height]);
    let asset = block.image.as_ref().unwrap();
    assert_eq!(asset.ext, "png");
    assert!(
        asset.width > 1000 && asset.height > 1400,
        "{}x{}",
        asset.width,
        asset.height
    );
    let decoded = image::load_from_memory(&asset.data).unwrap();
    assert_eq!(
        (decoded.width(), decoded.height()),
        (asset.width, asset.height)
    );
    assert!(page.background.is_none());
    assert!(page.furniture.is_empty());
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn furniture_only_scan_page_falls_back_to_full_page_image() {
    if !models_ready() {
        eprintln!("skip: models not set");
        return;
    }
    let doc = parse_pdf(&fixture("scan_page_number.pdf"), &ParseOptions::default()).unwrap();
    assert!(doc.scanned);
    assert_eq!(doc.pages.len(), 1);
    let page = &doc.pages[0];
    assert_eq!(page.blocks.len(), 1, "blocks={:?}", page.blocks);
    assert_eq!(page.blocks[0].kind, BlockKind::Image);
    assert_eq!(page.blocks[0].bbox, [0.0, 0.0, page.width, page.height]);
    let asset = page.blocks[0].image.as_ref().unwrap();
    assert!(asset.width > 1000 && asset.height > 1400);
    assert!(page.background.is_none());
    assert!(
        page.furniture.iter().any(|block| block.text.contains("12")),
        "OCR page number should be kept as furniture: {:?}",
        page.furniture
    );
}

#[test]
fn force_ocr_routes_digital_pages_to_ocr() {
    let empty = std::env::temp_dir().join("unidoc-empty-models-force-ocr-task12");
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();

    let err = parse_pdf(
        &fixture("quarterly-review.pdf"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            force_ocr: true,
            ..ParseOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, EngineError::Ocr(_)), "{err:?}");
    assert!(
        err.to_string().contains("fetch_models.py")
            || err.to_string().contains("UNIDOC_MODELS_DIR")
    );

    let doc = parse_pdf(
        &fixture("quarterly-review.pdf"),
        &ParseOptions {
            models_dir: Some(empty.clone()),
            ocr_enabled: false,
            force_ocr: true,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(doc.scanned);
    assert_eq!(doc.pages.len(), 3);
    for page in &doc.pages {
        assert_eq!(page.blocks.len(), 1);
        assert_eq!(page.blocks[0].kind, BlockKind::Image);
        assert!(page.background.is_none());
    }
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn parse_file_sniffs_pdf_content_and_rejects_unknown_input() {
    let dir = std::env::temp_dir().join(format!("unidoc-parse-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bytes = std::fs::read(fixture("corpus/03_tables.pdf")).unwrap();

    let sniffed = dir.join("report.bin");
    std::fs::write(&sniffed, &bytes).unwrap();
    let doc = parse_file(&sniffed, &ParseOptions::default()).unwrap();
    assert_eq!(doc.pages.len(), 1);

    let upper = dir.join("REPORT.PDF");
    std::fs::write(&upper, &bytes).unwrap();
    let doc = parse_file(&upper, &ParseOptions::default()).unwrap();
    assert_eq!(doc.pages.len(), 1);

    let unknown = dir.join("notes.txt");
    std::fs::write(&unknown, b"hello").unwrap();
    assert!(matches!(
        parse_file(&unknown, &ParseOptions::default()),
        Err(EngineError::Input(_))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn digital_table_text_is_not_duplicated_in_paragraphs() {
    let doc = parse_pdf(&fixture("corpus/03_tables.pdf"), &ParseOptions::default()).unwrap();
    let paragraphs: String = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind != BlockKind::Table)
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!paragraphs.contains("Revenue"), "{paragraphs}");
    assert!(!paragraphs.contains("EMEA"), "{paragraphs}");
    let tables: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .collect();
    assert_eq!(tables.len(), 2);
    let rows = &tables[1].table.as_ref().unwrap().rows;
    assert_eq!(rows[0], vec!["Region", "Open deals", "Value"]);
    assert_eq!(rows[1], vec!["EMEA", "14", "2.8M"]);
    assert!(doc.pages[0].background.is_some());
}

#[test]
fn form_grid_fixture_produces_multiple_tables_and_keeps_outside_text() {
    let doc = parse_pdf(&fixture("form_grid.pdf"), &ParseOptions::default()).unwrap();
    let tables: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .collect();
    assert_eq!(tables.len(), 4);
    let paragraphs: String = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind != BlockKind::Table)
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        paragraphs.contains("Vendor registration form"),
        "{paragraphs}"
    );
    assert!(
        paragraphs.contains("Submit the signed form"),
        "{paragraphs}"
    );
    // Cell text inside the extracted grids must not leak into body blocks.
    assert!(!paragraphs.contains("Widget"), "{paragraphs}");
    assert!(!paragraphs.contains("Reference number"), "{paragraphs}");
    assert!(!paragraphs.contains("Revenue"), "{paragraphs}");
    // Table blocks themselves carry no loose paragraph text.
    for table in &tables {
        assert!(table.text.is_empty(), "{:?}", table.text);
    }
}

#[test]
fn borderless_table_fixture_extracts_table_and_prose_stays_table_free() {
    let doc = parse_pdf(&fixture("borderless_table.pdf"), &ParseOptions::default()).unwrap();
    let tables: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .collect();
    assert_eq!(tables.len(), 1);
    let rows = &tables[0].table.as_ref().unwrap().rows;
    assert_eq!(rows[0], vec!["Region", "Q1", "Q2", "Q3", "Q4"]);
    assert_eq!(rows[1], vec!["EMEA", "12.4", "14.1", "15.0", "16.2"]);
    let paragraphs: String = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind != BlockKind::Table)
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        paragraphs.contains("Quarterly sales by region"),
        "{paragraphs}"
    );
    assert!(paragraphs.contains("Figures are unaudited"), "{paragraphs}");
    assert!(!paragraphs.contains("EMEA"), "{paragraphs}");

    let prose = parse_pdf(&fixture("prose_no_tables.pdf"), &ParseOptions::default()).unwrap();
    assert!(prose.pages[0]
        .blocks
        .iter()
        .all(|b| b.kind != BlockKind::Table));
    let text = join_text(&prose);
    assert!(text.contains("ACME Research Institute"), "{text}");
    assert!(text.contains("Draft for internal review"), "{text}");

    let short_cells =
        parse_pdf(&fixture("short_cells_layout.pdf"), &ParseOptions::default()).unwrap();
    assert!(short_cells.pages[0]
        .blocks
        .iter()
        .all(|b| b.kind != BlockKind::Table));
    let short_text = join_text(&short_cells);
    assert!(short_text.contains("Programme notes"), "{short_text}");
    assert!(short_text.contains("Research") && short_text.contains("Handover"));
}

#[test]
fn partial_outer_table_fixture_stays_one_table() {
    let doc = parse_pdf(
        &fixture("partial_outer_table.pdf"),
        &ParseOptions::default(),
    )
    .unwrap();
    let tables: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .collect();
    assert_eq!(tables.len(), 1);
    let table = tables[0].table.as_ref().unwrap();
    assert_eq!(table.rows.len(), 7);
    assert_eq!(
        table.rows[0],
        vec!["Layer", "Output", "Small", "Base", "Wide"]
    );
    assert_eq!(table.rows[2][0], "conv2");
    let paragraphs: String = doc.pages[0]
        .blocks
        .iter()
        .filter(|b| b.kind != BlockKind::Table)
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        paragraphs.contains("Architecture comparison"),
        "{paragraphs}"
    );
    assert!(!paragraphs.contains("conv2"), "{paragraphs}");
}

#[test]
fn serialized_document_matches_pdftoall_json_contract() {
    let doc = parse_pdf(&fixture("quarterly-review.pdf"), &ParseOptions::default()).unwrap();
    let value = serde_json::to_value(&doc).unwrap();
    assert_eq!(value["schema"], "pdftoall-document/1");
    assert_eq!(value["engine"], "unidoc");
    assert_eq!(value["pages"].as_array().unwrap().len(), 3);
    assert_eq!(value["pages"][0]["number"], 1);
    let json = value.to_string();
    assert!(!json.contains("\"ocr_line\":true"), "ocr_line set: {json}");
}

#[test]
fn rotated_pages_normalize_into_upright_canonical_boxes() {
    let landscape = parse_pdf(&fixture("rotated_landscape.pdf"), &ParseOptions::default()).unwrap();
    let page = &landscape.pages[0];
    assert!(page.width > page.height, "{}x{}", page.width, page.height);
    assert!((page.width - 595.32).abs() < 0.5, "{}", page.width);
    let text = join_text(&landscape);
    assert!(text.contains("LANDSCAPE RAW"), "{text:?}");
    for block in &page.blocks {
        assert!(
            block.bbox[0] >= -0.5
                && block.bbox[1] >= -0.5
                && block.bbox[2] <= page.width + 0.5
                && block.bbox[3] <= page.height + 0.5,
            "block outside canonical page: {:?}",
            block.bbox
        );
    }

    let display = parse_pdf(&fixture("rotated_display.pdf"), &ParseOptions::default()).unwrap();
    let page = &display.pages[0];
    assert!(page.height > page.width, "{}x{}", page.width, page.height);
    assert!((page.height - 595.32).abs() < 0.5, "{}", page.height);
    let text = join_text(&display);
    assert!(text.contains("UPRIGHT DISPLAY"), "{text:?}");
    for block in &page.blocks {
        assert!(
            block.bbox[0] >= -0.5
                && block.bbox[1] >= -0.5
                && block.bbox[2] <= page.width + 0.5
                && block.bbox[3] <= page.height + 0.5,
            "block outside canonical page: {:?}",
            block.bbox
        );
    }
}

#[test]
fn smask_image_page_keeps_white_transparent_background() {
    let doc = parse_pdf(&fixture("transparent_smask.pdf"), &ParseOptions::default()).unwrap();
    let images: Vec<_> = doc.pages[0]
        .blocks
        .iter()
        .filter(|block| block.kind == BlockKind::Image)
        .filter_map(|block| block.image.as_ref())
        .collect();
    assert_eq!(images.len(), 1, "expected one picture block");
    let pixels = image::load_from_memory(&images[0].data).unwrap().to_rgb8();
    let corner = pixels.get_pixel(0, 0).0;
    assert!(corner.iter().all(|&value| value > 245), "{corner:?}");
}
