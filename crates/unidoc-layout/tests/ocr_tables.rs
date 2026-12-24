use image::{Rgb, RgbImage};
use std::path::PathBuf;
use unidoc_layout::ocr_layout::{OcrLayoutContext, OcrLineInput, RectMap};
use unidoc_layout::ocr_tables::{detect_grids, detect_raster_tables};
use unidoc_model::BlockKind;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}
fn line(text: &str, b: [f64; 4]) -> OcrLineInput {
    OcrLineInput {
        text: text.into(),
        bbox: b,
        quad: [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]],
        angle: 0.0,
        confidence: 0.99,
    }
}

fn rotated_line(text: &str, b: [f64; 4], angle: f32, quad: [[f64; 2]; 4]) -> OcrLineInput {
    OcrLineInput {
        text: text.into(),
        bbox: b,
        quad,
        angle,
        confidence: 0.99,
    }
}

fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 3]) {
    for y in y0..y1 {
        for x in x0..x1 {
            img.put_pixel(x, y, Rgb(color));
        }
    }
}

#[test]
fn raster_grids_match_rendered_tables() {
    let pdf = unidoc_pdf::PdfDoc::open(&fixture("corpus/03_tables.pdf")).unwrap();
    let img = pdf.render(0, 200.0).unwrap();
    let grids = detect_grids(&img);
    assert_eq!(grids.len(), 2, "grids={grids:?}");
    assert_eq!(grids[0].col_edges.len(), 5);
    assert_eq!(grids[0].row_edges.len(), 6);
    assert_eq!(grids[1].col_edges.len(), 4);
    assert_eq!(grids[1].row_edges.len(), 5);
}

#[test]
fn raster_table_merged_cells_and_fill() {
    // 200x100 px: header row spans both columns (vertical divider only in the lower row).
    let mut img = RgbImage::from_pixel(200, 100, Rgb([255, 255, 255]));
    for x in 0..200 {
        for y in [0u32, 50, 99] {
            img.put_pixel(x, y, Rgb([0, 0, 0]));
        }
    }
    for y in 0..100 {
        img.put_pixel(0, y, Rgb([0, 0, 0]));
        img.put_pixel(199, y, Rgb([0, 0, 0]));
        if y >= 50 {
            img.put_pixel(99, y, Rgb([0, 0, 0]));
        }
    }
    let grids = detect_grids(&img);
    assert_eq!(grids.len(), 1);
    let lines = vec![
        line("Merged", [10.0, 15.0, 90.0, 30.0]),
        line("A", [10.0, 65.0, 40.0, 80.0]),
        line("B", [110.0, 65.0, 140.0, 80.0]),
    ];
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 200.0,
        page_height: 100.0,
        map: RectMap {
            sx: 1.0,
            sy: 1.0,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.col_edges.len(), 3);
    assert_eq!(t.cells[0][0].as_ref().unwrap().colspan, 2);
    assert!(t.cells[0][1].is_none());
    assert_eq!(t.cells[0][0].as_ref().unwrap().text, "Merged");
    assert_eq!(t.cells[1][1].as_ref().unwrap().text, "B");
    assert_eq!(used.len(), 3);
    assert_eq!(tables[0].kind, BlockKind::Table);
}

#[test]
fn raster_table_dark_header_keeps_fill_and_uses_light_text_style() {
    // 320x140 table: dark filled header row (3 rows x 2 cols) with white
    // glyph-like strokes, then plain white body cells.
    let background = [31u8, 41, 55]; // #1F2937
    let black = [0u8, 0, 0];
    let white = [255u8, 255, 255];
    let mut img = RgbImage::from_pixel(320, 140, Rgb(white));
    fill_rect(&mut img, 10, 9, 310, 44, background);
    for y in [9u32, 44, 87, 130] {
        fill_rect(&mut img, 10, y, 310, y + 1, black);
    }
    for x in [10u32, 159, 309] {
        fill_rect(&mut img, x, 9, x + 1, 130, black);
    }
    for x in [30u32, 38, 46, 54, 62, 180, 188, 196, 204, 212] {
        fill_rect(&mut img, x, 18, x + 4, 36, white);
    }
    let lines = vec![
        line("Total", [30.0, 18.0, 66.0, 36.0]),
        line("Value", [180.0, 18.0, 216.0, 36.0]),
        line("North", [25.0, 55.0, 80.0, 70.0]),
        line("42", [180.0, 55.0, 210.0, 70.0]),
        line("South", [25.0, 98.0, 80.0, 113.0]),
        line("7", [185.0, 98.0, 205.0, 113.0]),
    ];
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 320.0,
        page_height: 140.0,
        map: RectMap {
            sx: 1.0,
            sy: 1.0,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let grids = detect_grids(&img);
    assert_eq!(grids.len(), 1, "grids={grids:?}");
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used.len(), lines.len());
    assert!(!tables[0].ocr_line);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows[0], vec!["Total", "Value"]);
    assert_eq!(t.rows[1], vec!["North", "42"]);
    for (col, slot) in t.cells[0].iter().enumerate() {
        let cell = slot.as_ref().unwrap();
        assert_eq!(cell.fill, "#1F2937", "col {col}");
        assert_eq!(cell.color, "#FFFFFF", "col {col}");
        assert!(cell.bold, "col {col}");
        assert_eq!(cell.runs[0].color, "#FFFFFF", "col {col}");
        assert!(cell.runs[0].bold, "col {col}");
    }
    let body = t.cells[1][0].as_ref().unwrap();
    assert_eq!(body.text, "North");
    assert_eq!(body.color, "#000000");
    assert!(body.fill.is_empty());
    assert!(!body.bold);
    assert_eq!(t.cells[1][1].as_ref().unwrap().text, "42");
    assert_eq!(t.cells[2][1].as_ref().unwrap().text, "7");
}

#[test]
fn raster_table_preserves_rotated_header_cell_text_and_rotation() {
    let black = [0u8, 0, 0];
    let mut img = RgbImage::from_pixel(220, 100, Rgb([255, 255, 255]));
    for y in [0u32, 50, 99] {
        fill_rect(&mut img, 0, y, 220, y + 1, black);
    }
    for x in [0u32, 109, 219] {
        fill_rect(&mut img, x, 0, x + 1, 100, black);
    }
    // Col 0 header: bottom-to-top text via angle 90. Col 1 header: text
    // rotated top-to-bottom, encoded only in quad corners (angle left 0).
    let lines = vec![
        rotated_line(
            "Total",
            [25.0, 10.0, 41.0, 42.0],
            90.0,
            [[25.0, 42.0], [25.0, 10.0], [41.0, 10.0], [41.0, 42.0]],
        ),
        rotated_line(
            "Value",
            [130.0, 10.0, 146.0, 42.0],
            0.0,
            [[146.0, 10.0], [146.0, 42.0], [130.0, 42.0], [130.0, 10.0]],
        ),
        line("A", [20.0, 62.0, 40.0, 77.0]),
        line("B", [130.0, 62.0, 150.0, 77.0]),
    ];
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 220.0,
        page_height: 100.0,
        map: RectMap {
            sx: 1.0,
            sy: 1.0,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used.len(), 4);
    assert!(!tables[0].ocr_line);
    let t = tables[0].table.as_ref().unwrap();
    let left = t.cells[0][0].as_ref().unwrap();
    assert_eq!(left.text, "Total");
    assert_eq!(left.rotation, 90.0);
    assert_eq!(left.runs[0].text, "Total");
    assert_eq!(left.runs[0].font_size, left.font_size);
    let right = t.cells[0][1].as_ref().unwrap();
    assert_eq!(right.text, "Value");
    assert_eq!(right.rotation, 270.0);
    assert_eq!(right.runs[0].text, "Value");
    assert_eq!(t.cells[1][0].as_ref().unwrap().rotation, 0.0);
    assert_eq!(t.cells[1][1].as_ref().unwrap().rotation, 0.0);
    assert_eq!(t.rows, vec![vec!["Total", "Value"], vec!["A", "B"]]);
    assert!(t
        .cells
        .iter()
        .flatten()
        .flatten()
        .all(|cell| cell.rotation == 0.0 || cell.rotation == 90.0 || cell.rotation == 270.0));
}

#[test]
fn raster_table_detects_ru_en_header_vocabulary() {
    let black = [0u8, 0, 0];
    let mut img = RgbImage::from_pixel(220, 100, Rgb([255, 255, 255]));
    for y in [0u32, 33, 66, 99] {
        fill_rect(&mut img, 0, y, 220, y + 1, black);
    }
    for x in [0u32, 109, 219] {
        fill_rect(&mut img, x, 0, x + 1, 100, black);
    }
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 220.0,
        page_height: 100.0,
        map: RectMap {
            sx: 1.0,
            sy: 1.0,
            ox: 0.0,
            oy: 0.0,
        },
    };
    for (left, right) in [
        ("Name", "Qty"),
        ("Наименование", "Количество"),
        ("Table", "Value"),
    ] {
        let lines = vec![
            // Header text sits left in its cell (raw alignment left), so a
            // centered header cell proves first-row detection fired.
            line(left, [10.0, 12.0, 60.0, 27.0]),
            line(right, [119.0, 12.0, 169.0, 27.0]),
            line("North", [10.0, 45.0, 55.0, 60.0]),
            line("42", [119.0, 45.0, 139.0, 60.0]),
            line("South", [10.0, 78.0, 55.0, 93.0]),
            line("7", [119.0, 78.0, 139.0, 93.0]),
        ];
        let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
        assert_eq!(tables.len(), 1, "{left}/{right}");
        assert_eq!(used.len(), lines.len(), "{left}/{right}");
        let t = tables[0].table.as_ref().unwrap();
        assert_eq!(t.rows[0], vec![left, right]);
        assert_eq!(t.cells[0][0].as_ref().unwrap().align, "center", "{left}");
        assert_eq!(t.cells[0][1].as_ref().unwrap().align, "center", "{right}");
        assert_eq!(t.cells[1][0].as_ref().unwrap().align, "left", "{left}");
        assert_eq!(t.cells[2][1].as_ref().unwrap().align, "left", "{right}");
        assert!(!tables[0].ocr_line);
    }
}

#[test]
fn raster_table_consumes_only_inside_lines() {
    let pdf = unidoc_pdf::PdfDoc::open(&fixture("corpus/05_scan_cyrillic.pdf")).unwrap();
    let img = pdf.render(0, 200.0).unwrap();
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: 595.28,
        page_height: 841.89,
        map: RectMap {
            sx: 595.28 / img.width() as f64,
            sy: 841.89 / img.height() as f64,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let grids = detect_grids(&img);
    assert!(!grids.is_empty());
    let g = &grids[0];
    let inside = line(
        "Inside",
        [
            g.bbox[0] + 10.0,
            g.bbox[1] + 10.0,
            g.bbox[0] + 80.0,
            g.bbox[1] + 25.0,
        ],
    );
    let outside = line("Outside", [10.0, 10.0, 80.0, 25.0]);
    let (tables, used) = detect_raster_tables(&img, &[outside, inside], &ctx);
    assert_eq!(tables.len(), 1);
    assert_eq!(used, vec![1]);
}
