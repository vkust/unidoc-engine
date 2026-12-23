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
