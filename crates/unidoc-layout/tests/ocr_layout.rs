use image::RgbImage;
use std::path::PathBuf;
use unidoc_layout::ocr_layout::{
    estimate_line_style, ocr_blocks, ocr_text_lines, OcrLayoutContext, OcrLineInput, RectMap,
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
fn estimates_light_ink_and_styles_on_dark_filled_panel() {
    let img = image::open(fixture("styles_dark.png")).unwrap().to_rgb8();
    let meta: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("styles_dark.json")).unwrap())
            .unwrap();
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
    assert_eq!(regular.color, "#FFFFFF");
    assert!(!regular.bold && !regular.italic);
    let bold = estimate_line_style(&img, bbox("bold"), &map);
    assert_eq!(bold.color, "#FFFFFF");
    assert!(bold.bold && !bold.italic);
    let italic = estimate_line_style(&img, bbox("italic"), &map);
    assert_eq!(italic.color, "#FFFFFF");
    assert!(!italic.bold && italic.italic);
    let gold = estimate_line_style(&img, bbox("gold"), &map);
    assert_eq!(gold.color, "#FFD700");
    assert!(!gold.bold && !gold.italic);

    // The light ink colour/style flows through line extraction as well.
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 480.0,
        page_height: 220.0,
        map,
    };
    let lines = vec![ocr_line("Regular text", bbox("regular"))];
    let styled = ocr_text_lines(&lines, &ctx);
    assert_eq!(styled.len(), 1);
    assert_eq!(styled[0].color, "#FFFFFF");
    assert_eq!(styled[0].runs[0].color, "#FFFFFF");
    assert!(styled[0].font_size > 0.0);
}

#[test]
fn dark_panel_bbox_covering_the_whole_fill_still_inverts_polarity() {
    // White page, dark panel [20,20,180,70], white strokes inside it. The
    // caller passes the panel box, so the padded perimeter is the white page
    // while the panel interior is dark with light ink.
    let mut img = RgbImage::from_pixel(200, 90, image::Rgb([255, 255, 255]));
    fill_rect_color(&mut img, 20, 20, 180, 70, [31, 41, 55]);
    for x in [40u32, 52, 64, 76] {
        fill_rect_color(&mut img, x, 32, x + 6, 58, [255, 255, 255]);
    }
    let map = RectMap {
        sx: 1.0,
        sy: 1.0,
        ox: 0.0,
        oy: 0.0,
    };
    let style = estimate_line_style(&img, [20.0, 20.0, 180.0, 70.0], &map);
    assert_eq!(style.color, "#FFFFFF");
    assert!(style.bold);
}

#[test]
fn ocr_body_snap_keeps_12pt_heading_on_10pt_page() {
    let img = RgbImage::from_pixel(900, 600, image::Rgb([255, 255, 255]));
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 810.0,
        page_height: 540.0,
        map: RectMap {
            sx: 0.9,
            sy: 1.0 / 0.65,
            ox: 0.0,
            oy: 0.0,
        },
    };
    // 12 px and 10 px boxes at sy=1/0.65 estimate 12 pt and 10 pt.
    let lines = vec![
        ocr_line("Annual Results", [40.0, 40.0, 400.0, 52.0]),
        ocr_line(
            "First body line of the paragraph.",
            [40.0, 80.0, 500.0, 90.0],
        ),
        ocr_line(
            "Second body line continues here.",
            [40.0, 92.0, 500.0, 102.0],
        ),
        ocr_line("Third body line ends it.", [40.0, 104.0, 500.0, 114.0]),
    ];
    let text_lines = ocr_text_lines(&lines, &ctx);
    assert_eq!(text_lines[0].font_size, 12.0);
    assert!(text_lines[1..].iter().all(|line| line.font_size == 10.0));
    let blocks = ocr_blocks(&lines, &ctx);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].kind, BlockKind::Heading);
    assert_eq!(blocks[0].text, "Annual Results");
    assert_eq!(blocks[0].font_size, 12.0);
    assert_eq!(blocks[1].kind, BlockKind::Paragraph);
    assert_eq!(blocks[1].lines.len(), 3);
    assert!(blocks.iter().all(|block| !block.ocr_line));
}

#[test]
fn ocr_body_snap_keeps_bold_heading_size() {
    let mut img = RgbImage::from_pixel(900, 600, image::Rgb([255, 255, 255]));
    // Three 4x9 px strokes: area 108, 3x3 erosion 42 -> e1 ~= 0.389 (bold).
    for x in [42u32, 48, 54] {
        fill_rect(&mut img, x, 41, x + 4, 50);
    }
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 810.0,
        page_height: 540.0,
        map: RectMap {
            sx: 0.9,
            sy: 1.0 / 0.65,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let lines = vec![
        ocr_line("Bold Subtitle", [40.0, 40.0, 200.0, 51.0]),
        ocr_line(
            "Body line one follows the subtitle.",
            [40.0, 80.0, 500.0, 90.0],
        ),
        ocr_line(
            "Body line two continues the text.",
            [40.0, 92.0, 500.0, 102.0],
        ),
        ocr_line("Body line three ends it.", [40.0, 104.0, 500.0, 114.0]),
    ];
    let text_lines = ocr_text_lines(&lines, &ctx);
    assert!(text_lines[0].bold);
    assert_eq!(text_lines[0].font_size, 11.0);
    let blocks = ocr_blocks(&lines, &ctx);
    assert_eq!(blocks[0].kind, BlockKind::Heading);
    assert!(blocks[0].bold);
    assert_eq!(blocks[0].font_size, 11.0);
    assert!(blocks.iter().all(|block| !block.ocr_line));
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

fn fill_rect_color(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 3]) {
    for y in y0..y1 {
        for x in x0..x1 {
            img.put_pixel(x, y, image::Rgb(color));
        }
    }
}

fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) {
    fill_rect_color(img, x0, y0, x1, y1, [0, 0, 0]);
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
