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

#[cfg(test)]
mod skew_regression {
    use super::*;

    /// Tall table with many short rows and a larger total skew: the top row's
    /// rule is ~20px away from the averaged grid edge, larger than 25% of the
    /// 44px row height. The adaptive window must follow the table-wide skew.
    #[test]
    fn tall_skewed_table_keeps_top_row_columns() {
        let (w, h) = (400u32, 500u32);
        let mut img = RgbImage::from_pixel(w, h, Rgb([255, 255, 255]));
        let rows: Vec<u32> = (0..=10).map(|i| 20 + i * 44).collect();
        let cols = [40.0f64, 120.0, 200.0, 280.0, 360.0];
        let slant = 0.08f64;
        for y in 20..=460u32 {
            for &base in &cols {
                let x = (base + (f64::from(y) - 20.0) * slant).round() as i32;
                for dx in -1..=1 {
                    let px = (x + dx).clamp(0, w as i32 - 1) as u32;
                    img.put_pixel(px, y, Rgb([0, 0, 0]));
                }
            }
        }
        for &y in &rows {
            for x in 40..=399u32 {
                img.put_pixel(x, y, Rgb([0, 0, 0]));
                img.put_pixel(x, (y + 1).min(h - 1), Rgb([0, 0, 0]));
            }
        }
        let grids = detect_grids(&img);
        assert_eq!(grids.len(), 1, "grids={grids:?}");
        let lines = vec![
            line("A", [55.0, 32.0, 75.0, 52.0]),
            line("B", [140.0, 32.0, 160.0, 52.0]),
            line("C", [220.0, 32.0, 240.0, 52.0]),
            line("D", [300.0, 32.0, 320.0, 52.0]),
            line("1", [60.0, 76.0, 75.0, 96.0]),
            line("2", [145.0, 76.0, 160.0, 96.0]),
            line("3", [225.0, 76.0, 240.0, 96.0]),
            line("4", [305.0, 76.0, 320.0, 96.0]),
        ];
        let ctx = OcrLayoutContext {
            image: &img,
            page_width: 400.0,
            page_height: 500.0,
            map: RectMap {
                sx: 1.0,
                sy: 1.0,
                ox: 0.0,
                oy: 0.0,
            },
        };
        let (tables, _used) = detect_raster_tables(&img, &lines, &ctx);
        assert_eq!(tables.len(), 1, "tables={tables:?}");
        let t = tables[0].table.as_ref().unwrap();
        assert_eq!(t.col_edges.len(), 5);
        assert_eq!(t.rows[0], vec!["A", "B", "C", "D"]);
        assert_eq!(t.rows[1], vec!["1", "2", "3", "4"]);
    }

    /// A slanted vertical rule shifts ~12px from the average grid edge at the
    /// top row; the old ±3px probe missed it and collapsed the row into one cell.
    #[test]
    fn skewed_grid_keeps_four_columns_in_build_table() {
        let (w, h) = (400u32, 400u32);
        let mut img = RgbImage::from_pixel(w, h, Rgb([255, 255, 255]));
        let rows = [20u32, 100, 200, 300, 380];
        let cols = [40.0f64, 120.0, 200.0, 280.0, 360.0];
        let slant = 0.08f64;
        for y in 20..=380u32 {
            for &base in &cols {
                let x = (base + (f64::from(y) - 20.0) * slant).round() as i32;
                for dx in -1..=1 {
                    let px = (x + dx).clamp(0, w as i32 - 1) as u32;
                    img.put_pixel(px, y, Rgb([0, 0, 0]));
                }
            }
        }
        for &y in &rows {
            for x in 40..=390u32 {
                img.put_pixel(x, y, Rgb([0, 0, 0]));
                img.put_pixel(x, (y + 1).min(h - 1), Rgb([0, 0, 0]));
            }
        }
        let grids = detect_grids(&img);
        assert_eq!(grids.len(), 1, "grids={grids:?}");
        assert_eq!(grids[0].col_edges.len(), 5, "cols={:?}", grids[0].col_edges);
        let lines = vec![
            line("A", [55.0, 45.0, 75.0, 65.0]),
            line("B", [140.0, 45.0, 160.0, 65.0]),
            line("C", [220.0, 45.0, 240.0, 65.0]),
            line("D", [300.0, 45.0, 320.0, 65.0]),
            line("1", [70.0, 135.0, 85.0, 155.0]),
            line("2", [155.0, 135.0, 170.0, 155.0]),
            line("3", [240.0, 135.0, 255.0, 155.0]),
            line("4", [320.0, 135.0, 335.0, 155.0]),
        ];
        let ctx = OcrLayoutContext {
            image: &img,
            page_width: 400.0,
            page_height: 400.0,
            map: RectMap {
                sx: 1.0,
                sy: 1.0,
                ox: 0.0,
                oy: 0.0,
            },
        };
        let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
        assert_eq!(tables.len(), 1, "tables={tables:?}");
        assert_eq!(used.len(), lines.len());
        let t = tables[0].table.as_ref().unwrap();
        assert_eq!(t.col_edges.len(), 5);
        assert_eq!(t.rows[0], vec!["A", "B", "C", "D"]);
        assert_eq!(t.rows[1], vec!["1", "2", "3", "4"]);
    }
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
    assert_eq!(g.col_edges.len(), 5, "scanned table is 4 columns: {g:?}");
    assert_eq!(g.row_edges.len(), 5, "scanned table is 4 rows: {g:?}");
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

fn blank_ctx(img: &RgbImage) -> OcrLayoutContext<'_> {
    OcrLayoutContext {
        image: img,
        page_width: img.width() as f64,
        page_height: img.height() as f64,
        map: RectMap {
            sx: 1.0,
            sy: 1.0,
            ox: 0.0,
            oy: 0.0,
        },
    }
}

#[test]
fn borderless_table_detected_without_rules() {
    // Plain white page (no ruling lines) with a 3x3 aligned OCR table:
    // header row plus two body rows, left-aligned text and right-aligned
    // numeric columns.
    let img = RgbImage::from_pixel(640, 300, Rgb([255, 255, 255]));
    let lines = vec![
        line("Region", [40.0, 36.0, 106.0, 54.0]),
        line("Revenue", [260.0, 36.0, 340.0, 54.0]),
        line("Change", [470.0, 36.0, 544.0, 54.0]),
        line("North", [40.0, 110.0, 100.0, 128.0]),
        line("1,240", [275.0, 110.0, 340.0, 128.0]),
        line("+12%", [489.0, 110.0, 544.0, 128.0]),
        line("South", [40.0, 184.0, 100.0, 202.0]),
        line("980", [295.0, 184.0, 340.0, 202.0]),
        line("+4%", [504.0, 184.0, 544.0, 202.0]),
    ];
    let ctx = blank_ctx(&img);
    assert!(detect_grids(&img).is_empty());
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used, (0..lines.len()).collect::<Vec<_>>());
    assert!(!tables[0].ocr_line);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(
        t.rows,
        vec![
            vec!["Region", "Revenue", "Change"],
            vec!["North", "1,240", "+12%"],
            vec!["South", "980", "+4%"],
        ]
    );
    assert_eq!(t.col_edges.len(), 4);
    assert_eq!(t.row_edges.len(), 4);
    assert_eq!(t.cells.len(), 3);
    assert!(t
        .cells
        .iter()
        .all(|row| row.len() == 3 && row.iter().all(|slot| slot.as_ref().is_some())));
    assert_eq!(t.border_color, "");
    assert_eq!(t.border_width, 0.0);
    for (col, slot) in t.cells[0].iter().enumerate() {
        let header = slot.as_ref().unwrap();
        assert_eq!(header.align, "center", "header col {col}");
    }
    assert_eq!(t.cells[1][0].as_ref().unwrap().align, "left");
    assert_eq!(t.cells[1][1].as_ref().unwrap().align, "right");
    assert_eq!(t.cells[1][2].as_ref().unwrap().align, "right");
    assert_eq!(t.cells[2][1].as_ref().unwrap().align, "right");
    // No dark header fill on a plain white page.
    for row in &t.cells {
        for cell in row.iter().flatten() {
            assert!(cell.fill.is_empty(), "unexpected fill {cell:?}");
        }
    }
}

#[test]
fn borderless_table_joins_multiline_and_spanning_cells() {
    let img = RgbImage::from_pixel(640, 360, Rgb([255, 255, 255]));
    let lines = vec![
        // Row 0: header across three columns.
        line("Item", [40.0, 30.0, 76.0, 48.0]),
        line("Qty", [220.0, 30.0, 248.0, 48.0]),
        line("Amount", [350.0, 30.0, 398.0, 48.0]),
        // Row 1: first cell wraps ("North" / "America"), numeric columns right-aligned.
        line("North", [40.0, 92.0, 90.0, 110.0]),
        line("2", [232.0, 92.0, 242.0, 110.0]),
        line("1,200", [344.0, 92.0, 398.0, 110.0]),
        line("America", [40.0, 116.0, 100.0, 134.0]),
        // Row 2: col 1 ("Qty") is empty in this row; only col 0 and col 2 have cells.
        line("South", [40.0, 182.0, 95.0, 200.0]),
        line("980", [358.0, 182.0, 398.0, 200.0]),
        // Row 3: "Total" in col 0 and a wide cell spanning columns 1-2.
        line("Total", [40.0, 252.0, 82.0, 270.0]),
        line("Combined value", [220.0, 252.0, 398.0, 270.0]),
    ];
    let ctx = blank_ctx(&img);
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used, (0..lines.len()).collect::<Vec<_>>());
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows.len(), 4, "rows={:?}", t.rows);
    assert_eq!(t.rows[0], vec!["Item", "Qty", "Amount"]);
    assert_eq!(t.rows[1][0], "North\nAmerica");
    assert_eq!(t.rows[1][1], "2");
    assert_eq!(t.rows[1][2], "1,200");
    assert_eq!(t.rows[2][0], "South");
    assert_eq!(t.rows[2][1], "");
    assert_eq!(t.rows[2][2], "980");
    let empty = t.cells[2][1]
        .as_ref()
        .expect("empty col 1 cell is materialized");
    assert_eq!(empty.text, "");
    assert_eq!(empty.colspan, 1);
    assert_eq!(t.rows[3][0], "Total");
    assert_eq!(t.rows[3][1], "Combined value");
    let span = t.cells[3][1].as_ref().unwrap();
    assert_eq!(span.text, "Combined value");
    assert_eq!(span.colspan, 2);
    assert_eq!(span.rowspan, 1);
    assert!(t.cells[3][2].is_none(), "colspan slot is a continuation");
    assert_eq!(span.align, "center");
    assert!(!tables[0].ocr_line);
    // The wrapped cell carries the joined text and a newline run.
    let wrapped = t.cells[1][0].as_ref().unwrap();
    assert_eq!(wrapped.text, "North\nAmerica");
    assert!(wrapped.runs.iter().any(|run| run.text == "\n"));
    assert!(t
        .cells
        .iter()
        .flatten()
        .flatten()
        .all(|cell| !cell.text.contains('\r')));
}

#[test]
fn borderless_rejects_two_column_prose_paragraphs_and_udhr_lines() {
    let img = RgbImage::from_pixel(900, 700, Rgb([255, 255, 255]));
    let ctx = blank_ctx(&img);

    // Two-column prose with long wrapped lines (6+ words each): rejected by
    // the short-cell rule.
    let long_left = [
        "The committee reviewed the annual report",
        "and approved the proposed budget for",
        "the coming financial year after a",
        "detailed discussion of every item",
    ];
    let long_right = [
        "Members noted that revenue growth was",
        "stronger than forecast in every region",
        "while operating costs remained broadly",
        "in line with the previous year plan",
    ];
    let mut long_prose = Vec::new();
    for (index, (left, right)) in long_left.iter().zip(long_right.iter()).enumerate() {
        let y = 40.0 + index as f64 * 30.0;
        long_prose.push(line(left, [40.0, y, 280.0, y + 18.0]));
        long_prose.push(line(right, [320.0, y, 560.0, y + 18.0]));
    }
    let (tables, used) = detect_raster_tables(&img, &long_prose, &ctx);
    assert!(tables.is_empty(), "long two-column prose: {tables:?}");
    assert!(used.is_empty());

    // Two-column prose with short 4-word lines and no numeric/header/table
    // evidence: rejected by the average-word and evidence checks.
    let mut short_prose = Vec::new();
    for index in 0..5 {
        let y = 260.0 + index as f64 * 30.0;
        short_prose.push(line("Left column words here", [40.0, y, 190.0, y + 18.0]));
        short_prose.push(line("Right column words here", [330.0, y, 480.0, y + 18.0]));
    }
    let (tables, used) = detect_raster_tables(&img, &short_prose, &ctx);
    assert!(tables.is_empty(), "short two-column prose: {tables:?}");
    assert!(used.is_empty());

    // UDHR-like single-column prose: one full-width cell per line, no table.
    let mut udhr = Vec::new();
    for index in 0..8 {
        let y = 460.0 + index as f64 * 28.0;
        udhr.push(line(
            "All human beings are born free and equal in dignity and rights",
            [40.0, y, 560.0, y + 18.0],
        ));
    }
    let (tables, used) = detect_raster_tables(&img, &udhr, &ctx);
    assert!(tables.is_empty(), "single-column prose: {tables:?}");
    assert!(used.is_empty());

    // Paragraph lines with a first-line indent: same rejection.
    let mut paragraph = Vec::new();
    for index in 0..5 {
        let y = 40.0 + index as f64 * 28.0;
        let x0 = if index == 0 { 70.0 } else { 40.0 };
        paragraph.push(line(
            "This paragraph has wrapped lines and an indented first line.",
            [x0, y, 520.0, y + 18.0],
        ));
    }
    let (tables, used) = detect_raster_tables(&img, &paragraph, &ctx);
    assert!(tables.is_empty(), "indented paragraph: {tables:?}");
    assert!(used.is_empty());
}

#[test]
fn borderless_consumes_only_table_lines_next_to_prose() {
    // A 3-column borderless table in the top half and a two-column prose
    // block below it; only the table's lines are consumed.
    let img = RgbImage::from_pixel(700, 420, Rgb([255, 255, 255]));
    let mut lines = vec![
        line("Name", [40.0, 30.0, 82.0, 48.0]),
        line("Qty", [220.0, 30.0, 248.0, 48.0]),
        line("Value", [390.0, 30.0, 434.0, 48.0]),
        line("North", [40.0, 96.0, 90.0, 114.0]),
        line("2", [232.0, 96.0, 242.0, 114.0]),
        line("1,200", [386.0, 96.0, 434.0, 114.0]),
        line("South", [40.0, 168.0, 92.0, 186.0]),
        line("4", [232.0, 168.0, 242.0, 186.0]),
        line("980", [398.0, 168.0, 434.0, 186.0]),
    ];
    let table_lines = lines.len();
    for index in 0..4 {
        let y = 260.0 + index as f64 * 28.0;
        lines.push(line(
            "The paragraph below the table is not part of it",
            [40.0, y, 300.0, y + 18.0],
        ));
        lines.push(line(
            "and must remain in the normal reading order",
            [360.0, y, 600.0, y + 18.0],
        ));
    }
    let ctx = blank_ctx(&img);
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used, (0..table_lines).collect::<Vec<_>>());
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.cells.len(), 3);
    assert_eq!(t.cells[0].len(), 3);
}

fn fixture_lines(meta: &serde_json::Value) -> Vec<OcrLineInput> {
    meta["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let b = entry["bbox"].as_array().unwrap();
            let bbox = [
                b[0].as_f64().unwrap(),
                b[1].as_f64().unwrap(),
                b[2].as_f64().unwrap(),
                b[3].as_f64().unwrap(),
            ];
            line(entry["text"].as_str().unwrap(), bbox)
        })
        .collect()
}

#[test]
fn borderless_table_dark_header_fixture_keeps_fill_white_text_and_multiline_cell() {
    let img = image::open(fixture("images/borderless_table.png"))
        .unwrap()
        .to_rgb8();
    let meta: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("images/borderless_table.json")).unwrap(),
    )
    .unwrap();
    let lines = fixture_lines(&meta);
    assert_eq!(lines.len(), 17);
    // 200 dpi scan mapped onto a 72 dpi page.
    let scale = 72.0 / 200.0;
    let ctx = OcrLayoutContext {
        image: &img,
        page_width: img.width() as f64 * scale,
        page_height: img.height() as f64 * scale,
        map: RectMap {
            sx: scale,
            sy: scale,
            ox: 0.0,
            oy: 0.0,
        },
    };
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used, (0..lines.len()).collect::<Vec<_>>());
    assert!(!tables[0].ocr_line);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows.len(), 4, "rows={:?}", t.rows);
    assert_eq!(t.rows[0], vec!["Region", "Revenue", "Change", "Comment"]);
    assert_eq!(
        t.rows[1],
        vec!["North America", "1,240", "+12%", "Record\nquarter"]
    );
    assert_eq!(t.rows[2], vec!["Europe", "980", "+4%", "Steady"]);
    assert_eq!(
        t.rows[3],
        vec!["Asia Pacific", "1,510", "+18%", "Expanding"]
    );
    for (col, slot) in t.cells[0].iter().enumerate() {
        let cell = slot
            .as_ref()
            .unwrap_or_else(|| panic!("header cell {col} missing"));
        assert_eq!(cell.fill, "#1F2937", "header fill col {col}");
        assert_eq!(cell.color, "#FFFFFF", "header color col {col}");
        assert!(cell.bold, "header bold col {col}");
        assert_eq!(cell.align, "center", "header align col {col}");
        assert_eq!(cell.runs[0].color, "#FFFFFF", "header run col {col}");
        assert!(cell.runs[0].bold, "header run bold col {col}");
    }
    let body = t.cells[1][0].as_ref().unwrap();
    assert_eq!(body.text, "North America");
    assert_eq!(body.color, "#000000");
    assert!(body.fill.is_empty());
    assert!(!body.bold);
    assert_eq!(body.align, "left");
    assert_eq!(body.runs[0].color, "#000000");
    let amount = t.cells[1][1].as_ref().unwrap();
    assert_eq!(amount.text, "1,240");
    assert_eq!(amount.align, "right");
    assert_eq!(amount.color, "#000000");
    assert!(amount.fill.is_empty());
    let wrapped = t.cells[1][3].as_ref().unwrap();
    assert_eq!(wrapped.text, "Record\nquarter");
    assert_eq!(wrapped.align, "left");
    assert_eq!(wrapped.color, "#000000");
    assert!(!wrapped.bold);
    assert!(wrapped.fill.is_empty());
    assert!(wrapped.runs.iter().any(|run| run.text == "\n"));
    let last = t.cells[3][2].as_ref().unwrap();
    assert_eq!(last.text, "+18%");
    assert_eq!(last.align, "right");
}

#[test]
fn borderless_table_detects_ru_header_vocabulary() {
    let img = RgbImage::from_pixel(460, 180, Rgb([255, 255, 255]));
    let ctx = blank_ctx(&img);
    let lines = vec![
        line("Наименование", [40.0, 30.0, 154.0, 48.0]),
        line("Количество", [260.0, 30.0, 348.0, 48.0]),
        line("Север", [40.0, 100.0, 92.0, 118.0]),
        line("42", [318.0, 100.0, 348.0, 118.0]),
    ];
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used.len(), 4);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(
        t.rows,
        vec![vec!["Наименование", "Количество"], vec!["Север", "42"]]
    );
    assert_eq!(t.cells[0][0].as_ref().unwrap().align, "center");
    assert_eq!(t.cells[0][1].as_ref().unwrap().align, "center");
    assert!(!tables[0].ocr_line);
}

#[test]
fn borderless_ignores_adjacent_short_single_cell_notes() {
    // Short single-cell notes directly above and below the table (12 px gap,
    // inside the old 0.9 * line-height continuation window and matching
    // column 0) must stay outside the table and unconsumed.
    let img = RgbImage::from_pixel(640, 320, Rgb([255, 255, 255]));
    let lines = vec![
        line("Note", [40.0, 4.0, 84.0, 22.0]),
        line("Name", [40.0, 30.0, 82.0, 48.0]),
        line("Qty", [260.0, 30.0, 288.0, 48.0]),
        line("North", [40.0, 100.0, 92.0, 118.0]),
        line("42", [274.0, 100.0, 288.0, 118.0]),
        line("South", [40.0, 170.0, 94.0, 188.0]),
        line("7", [281.0, 170.0, 288.0, 188.0]),
        line("Notes", [40.0, 200.0, 88.0, 218.0]),
    ];
    let ctx = blank_ctx(&img);
    let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(
        used,
        vec![1, 2, 3, 4, 5, 6],
        "adjacent note lines must not be consumed"
    );
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows.len(), 3, "rows={:?}", t.rows);
    assert_eq!(t.rows[2], vec!["South", "7"]);
    assert!(t
        .cells
        .iter()
        .flatten()
        .flatten()
        .all(|cell| !cell.text.contains("Note")));
    assert!(!tables[0].ocr_line);
}

#[test]
fn borderless_rejects_toc_year_lists_and_header_substring_words() {
    let img = RgbImage::from_pixel(700, 520, Rgb([255, 255, 255]));
    let ctx = blank_ctx(&img);

    // Table-of-contents style rows: short title + right-aligned plain page
    // numbers. No header vocabulary and only plain-integer numeric values.
    let mut toc = Vec::new();
    for (index, (title, page)) in [
        ("Introduction", "1"),
        ("Methods", "12"),
        ("Results", "27"),
        ("Discussion", "45"),
    ]
    .iter()
    .enumerate()
    {
        let y = 30.0 + index as f64 * 35.0;
        toc.push(line(title, [40.0, y, 200.0, y + 18.0]));
        toc.push(line(page, [290.0, y, 320.0, y + 18.0]));
    }
    let (tables, used) = detect_raster_tables(&img, &toc, &ctx);
    assert!(tables.is_empty(), "TOC-like rows: {tables:?}");
    assert!(used.is_empty());

    // Year/event list with a single recognized header word ("Year") and plain
    // integer years.
    let mut years = vec![
        line("Year", [40.0, 30.0, 82.0, 48.0]),
        line("Event", [260.0, 30.0, 308.0, 48.0]),
    ];
    for (index, (year, event)) in [
        ("2020", "Conference"),
        ("2021", "Workshop"),
        ("2022", "Summit"),
        ("2023", "Forum"),
    ]
    .iter()
    .enumerate()
    {
        let y = 90.0 + index as f64 * 35.0;
        years.push(line(year, [40.0, y, 84.0, y + 18.0]));
        years.push(line(event, [260.0, y, 330.0, y + 18.0]));
    }
    let (tables, used) = detect_raster_tables(&img, &years, &ctx);
    assert!(tables.is_empty(), "year/event list: {tables:?}");
    assert!(used.is_empty());

    // Header words that merely contain header tokens as substrings
    // ("Update" -> date, "United" -> unit) must not satisfy the header
    // vocabulary with exact whole-word matching, and "42"/"7" are plain
    // integers rather than strong numeric evidence.
    let substrings = vec![
        line("Update", [40.0, 30.0, 96.0, 48.0]),
        line("United", [260.0, 30.0, 308.0, 48.0]),
        line("North", [40.0, 100.0, 92.0, 118.0]),
        line("42", [288.0, 100.0, 308.0, 118.0]),
        line("South", [40.0, 170.0, 90.0, 188.0]),
        line("7", [292.0, 170.0, 308.0, 188.0]),
    ];
    let (tables, used) = detect_raster_tables(&img, &substrings, &ctx);
    assert!(tables.is_empty(), "header substring words: {tables:?}");
    assert!(used.is_empty());
}

#[test]
fn borderless_medium_fill_seeds_light_text_polarity() {
    for (fill, fill_hex) in [
        ([68u8, 114, 196], "#4472C4"),
        ([100u8, 116, 139], "#64748B"),
    ] {
        let mut img = RgbImage::from_pixel(640, 240, Rgb([255, 255, 255]));
        fill_rect(&mut img, 30, 20, 610, 72, fill);
        // Bold-like white glyph bars (3 strokes per header cell, 6x24 px).
        for x in [70u32, 270, 490] {
            for offset in [0u32, 14, 28] {
                fill_rect(
                    &mut img,
                    x + offset,
                    32,
                    x + offset + 6,
                    56,
                    [255, 255, 255],
                );
            }
        }
        let lines = vec![
            line("Region", [70.0, 32.0, 104.0, 56.0]),
            line("Revenue", [270.0, 32.0, 304.0, 56.0]),
            line("Change", [490.0, 32.0, 524.0, 56.0]),
            line("North", [70.0, 100.0, 110.0, 118.0]),
            line("42", [288.0, 100.0, 304.0, 118.0]),
            line("+1", [504.0, 100.0, 524.0, 118.0]),
            line("South", [70.0, 160.0, 110.0, 178.0]),
            line("7", [297.0, 160.0, 304.0, 178.0]),
            line("+2", [504.0, 160.0, 524.0, 178.0]),
        ];
        let ctx = blank_ctx(&img);
        let (tables, used) = detect_raster_tables(&img, &lines, &ctx);
        assert_eq!(tables.len(), 1, "fill {fill_hex}: tables={tables:?}");
        assert_eq!(used.len(), lines.len(), "fill {fill_hex}");
        let t = tables[0].table.as_ref().unwrap();
        for (col, slot) in t.cells[0].iter().enumerate() {
            let cell = slot.as_ref().unwrap();
            assert_eq!(cell.fill, fill_hex, "header fill col {col}");
            assert_eq!(cell.color, "#FFFFFF", "header color col {col}");
            assert!(cell.bold, "header bold col {col}");
            assert_eq!(cell.align, "center", "header align col {col}");
            assert_eq!(cell.runs[0].color, "#FFFFFF", "run color col {col}");
            assert!(cell.runs[0].bold, "run bold col {col}");
        }
        let body = t.cells[1][0].as_ref().unwrap();
        assert_eq!(body.text, "North");
        assert_eq!(body.color, "#000000");
        assert!(body.fill.is_empty());
        assert!(!body.bold);
        assert!(!tables[0].ocr_line);
    }
}

#[test]
fn borderless_two_row_table_requires_strong_header_or_fill_evidence() {
    let img = RgbImage::from_pixel(500, 180, Rgb([255, 255, 255]));
    let ctx = blank_ctx(&img);
    // 2x2 with a recognized header ("Name"/"Qty") is accepted.
    let header_key_value = vec![
        line("Name", [40.0, 30.0, 82.0, 48.0]),
        line("Qty", [260.0, 30.0, 288.0, 48.0]),
        line("North", [40.0, 100.0, 92.0, 118.0]),
        line("42", [274.0, 100.0, 288.0, 118.0]),
    ];
    let (tables, used) = detect_raster_tables(&img, &header_key_value, &ctx);
    assert_eq!(tables.len(), 1, "tables={tables:?}");
    assert_eq!(used.len(), 4);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows, vec![vec!["Name", "Qty"], vec!["North", "42"]]);
    assert_eq!(t.cells[0][0].as_ref().unwrap().align, "center");
    // 2x2 with plain non-header words and no numeric column: rejected.
    let plain = vec![
        line("Alpha", [40.0, 30.0, 88.0, 48.0]),
        line("Beta", [260.0, 30.0, 296.0, 48.0]),
        line("Gamma", [40.0, 100.0, 94.0, 118.0]),
        line("Delta", [260.0, 100.0, 300.0, 118.0]),
    ];
    let (tables, used) = detect_raster_tables(&img, &plain, &ctx);
    assert!(tables.is_empty(), "plain 2x2 words: {tables:?}");
    assert!(used.is_empty());
}
