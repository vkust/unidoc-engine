use image::RgbImage;
use std::path::PathBuf;
use unidoc_layout::ocr_layout::{
    estimate_line_style, ocr_blocks, OcrLayoutContext, OcrLineInput, RectMap,
};
use unidoc_model::BlockKind;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name)
}
fn ocr_line(text: &str, b: [f64; 4]) -> OcrLineInput {
    OcrLineInput {
        text: text.into(),
        bbox: b,
        quad: [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]],
        angle: 0.0,
        confidence: 0.99,
    }
}

#[test]
fn estimates_bold_italic_and_blue_from_rendered_text() {
    let img = image::open(fixture("styles.png")).unwrap().to_rgb8();
    let meta: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("styles.json")).unwrap()).unwrap();
    let map = RectMap {
        sx: 1.0,
        sy: 1.0,
        ox: 0.0,
        oy: 0.0,
    };
    let bbox = |key: &str| -> [f64; 4] {
        let a = meta[key].as_array().unwrap();
        [
            a[0].as_f64().unwrap(),
            a[1].as_f64().unwrap(),
            a[2].as_f64().unwrap(),
            a[3].as_f64().unwrap(),
        ]
    };
    let regular = estimate_line_style(&img, bbox("regular"), &map);
    let bold = estimate_line_style(&img, bbox("bold"), &map);
    let italic = estimate_line_style(&img, bbox("italic"), &map);
    assert!(!regular.bold && !regular.italic);
    assert!(bold.bold && !bold.italic);
    assert!(italic.italic && !italic.bold);
    let blue = estimate_line_style(&img, bbox("blue"), &map);
    assert_eq!(blue.color, "#1D6FB6");
}

#[test]
fn groups_ocr_lines_into_heading_paragraph_and_bullet_without_ocr_line_flag() {
    let img = RgbImage::from_pixel(1000, 1000, image::Rgb([255, 255, 255]));
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 500.0,
        page_height: 500.0,
        map: RectMap {
            sx: 0.5,
            sy: 0.5,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let lines = vec![
        ocr_line("Annual Report", [20.0, 20.0, 400.0, 64.0]), // 44px -> 24.4pt
        ocr_line(
            "First body line of the paragraph.",
            [20.0, 120.0, 600.0, 138.0],
        ),
        ocr_line(
            "Second body line continues here.",
            [20.0, 140.0, 600.0, 158.0],
        ),
        ocr_line("Third body line ends it.", [20.0, 160.0, 600.0, 178.0]),
        ocr_line("• Replace the intake form", [20.0, 220.0, 400.0, 238.0]),
    ];
    let blocks = ocr_blocks(&lines, &ctx);
    assert_eq!(blocks[0].kind, BlockKind::Heading);
    assert_eq!(blocks[0].level, 1);
    assert_eq!(blocks[0].font_name, "Arial");
    assert_eq!(blocks[1].kind, BlockKind::Paragraph);
    assert_eq!(blocks[1].lines.len(), 3);
    assert!(blocks[1].text.contains("Third body line ends it."));
    assert_eq!(blocks[2].kind, BlockKind::Bullet);
    assert_eq!(blocks[2].marker, "•");
    assert!(blocks.iter().all(|b| !b.ocr_line));
    assert!(blocks
        .iter()
        .all(|b| !b.runs.is_empty() || b.lines.iter().all(|l| !l.runs.is_empty())));
}

#[test]
fn ocr_reading_order_handles_two_columns() {
    let img = RgbImage::from_pixel(1000, 1000, image::Rgb([255, 255, 255]));
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 595.0,
        page_height: 842.0,
        map: RectMap {
            sx: 595.0 / 1000.0,
            sy: 842.0 / 1000.0,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let lines = vec![
        ocr_line("Right column sentence.", [560.0, 200.0, 920.0, 220.0]),
        ocr_line("Left column sentence.", [80.0, 200.0, 440.0, 220.0]),
    ];
    let blocks = ocr_blocks(&lines, &ctx);
    assert_eq!(blocks[0].text, "Left column sentence.");
    assert_eq!(blocks[1].text, "Right column sentence.");
}

fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) {
    for y in y0..y1 {
        for x in x0..x1 {
            img.put_pixel(x, y, image::Rgb([0, 0, 0]));
        }
    }
}

#[test]
fn page_baseline_raises_bold_threshold_on_dense_pages() {
    // A 3x34 bar has area 102 and erosion 1x32 -> e1 ~= 0.314: bold under the
    // fixed 0.27 fallback, not bold when the page baseline caps bold_thr at
    // 0.35. Three 10x34 bars have e1 = 8x32/340 ~= 0.753 and keep the page
    // baseline high.
    let mut img = RgbImage::from_pixel(400, 400, image::Rgb([255, 255, 255]));
    fill_rect(&mut img, 20, 20, 23, 54);
    for top in [100u32, 180, 260] {
        fill_rect(&mut img, 20, top, 30, top + 34);
    }
    let map = RectMap {
        sx: 1.0,
        sy: 1.0,
        ox: 0.0,
        oy: 0.0,
    };
    let borderline = [20.0, 20.0, 23.0, 54.0];
    assert!(estimate_line_style(&img, borderline, &map).bold);
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 400.0,
        page_height: 400.0,
        map,
    };
    let lines = vec![
        ocr_line("Borderline line", borderline),
        ocr_line("Dense one", [20.0, 100.0, 30.0, 134.0]),
        ocr_line("Dense two", [20.0, 180.0, 30.0, 214.0]),
        ocr_line("Dense three", [20.0, 260.0, 30.0, 294.0]),
    ];
    let blocks = ocr_blocks(&lines, &ctx);
    assert_eq!(blocks.len(), 4);
    let borderline_block = blocks.iter().find(|b| b.text == "Borderline line").unwrap();
    assert!(!borderline_block.bold);
    assert!(blocks
        .iter()
        .filter(|b| b.text != "Borderline line")
        .all(|b| b.bold));
    assert!(blocks.iter().all(|b| !b.ocr_line));
}
