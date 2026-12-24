use std::path::PathBuf;
use unidoc_layout::tables::extract_vector_tables;
use unidoc_model::BlockKind;
use unidoc_pdf::{GraphicKind, GraphicPrimitive, PdfChar, PdfDoc};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}
fn prim(kind: GraphicKind, b: [f64; 4], stroke: &str, fill: &str, width: f64) -> GraphicPrimitive {
    GraphicPrimitive {
        kind,
        bbox: b,
        stroke_color: stroke.into(),
        fill_color: fill.into(),
        stroke_width: width,
    }
}
fn ch(text: &str, x: f64, top: f64, size: f64) -> PdfChar {
    PdfChar {
        text: text.into(),
        bbox: [x, top, x + size * 0.5, top + size],
        font_name: "Helvetica".into(),
        font_size: size,
        bold: false,
        italic: false,
        underline: false,
        color: "#000000".into(),
        rotated: false,
    }
}

#[test]
fn vector_table_merges_fills_and_cells() {
    let g = vec![
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 300.0, 0.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 100.0, 300.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 50.0, 300.0, 50.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 0.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [300.0, 0.0, 300.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 0.0, 100.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [200.0, 50.0, 200.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Rect,
            [0.0, 0.0, 300.0, 50.0],
            "",
            "#DBEAFE",
            0.0,
        ),
    ];
    let chars = vec![
        ch("A", 10.0, 15.0, 10.0),
        ch("B", 110.0, 15.0, 10.0),
        ch("1", 10.0, 65.0, 10.0),
        ch("2", 110.0, 65.0, 10.0),
        ch("3", 210.0, 65.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].kind, BlockKind::Table);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.col_edges, vec![0.0, 100.0, 200.0, 300.0]);
    assert_eq!(t.row_edges, vec![0.0, 50.0, 100.0]);
    assert_eq!(t.cells.len(), 2);
    assert_eq!(t.cells[0][1].as_ref().unwrap().colspan, 2);
    assert!(t.cells[0][2].is_none());
    assert_eq!(t.cells[0][1].as_ref().unwrap().text, "B");
    assert_eq!(t.cells[0][1].as_ref().unwrap().fill, "#DBEAFE");
    assert_eq!(t.cells[1][2].as_ref().unwrap().text, "3");
}

#[test]
fn single_rule_is_not_a_table() {
    let g = vec![prim(
        GraphicKind::Line,
        [50.0, 100.0, 300.0, 100.0],
        "#000000",
        "",
        0.5,
    )];
    assert!(extract_vector_tables(&g, &[], 595.0, 842.0).is_empty());
}

#[test]
fn extracts_both_tables_from_fixture() {
    let pdf = PdfDoc::open(&fixture("corpus/03_tables.pdf")).unwrap();
    let tables = extract_vector_tables(
        &pdf.graphics(0).unwrap(),
        &pdf.chars(0).unwrap(),
        595.28,
        841.89,
    );
    assert_eq!(tables.len(), 2);
    let t0 = tables[0].table.as_ref().unwrap();
    assert_eq!(t0.rows.len(), 5);
    assert_eq!(t0.col_edges.len(), 5);
    assert_eq!(t0.rows[0], vec!["Quarter", "Revenue", "Costs", "Margin"]);
    assert_eq!(t0.rows[4][0], "Q4");
    assert!(t0.cells[0][0].as_ref().unwrap().bold);
    let t1 = tables[1].table.as_ref().unwrap();
    assert_eq!(t1.rows.len(), 4);
    assert_eq!(t1.rows[0], vec!["Region", "Open deals", "Value"]);
    assert_eq!(t1.rows[1], vec!["EMEA", "14", "2.8M"]);
    assert_eq!(t1.rows[2], vec!["APAC", "9", "1.7M"]);
    assert_eq!(t1.rows[3], vec!["Americas", "17", "3.4M"]);
    assert_eq!(t1.cells[2][2].as_ref().unwrap().text, "1.7M");
    assert_eq!(t0.border_color, "#64748B");
    assert_eq!(t0.border_width, 0.5);
}

#[test]
fn sample_pdf_table_cells_keep_decimal_values_intact() {
    let pdf = PdfDoc::open(&fixture("quarterly-review.pdf")).unwrap();
    let (width, height) = pdf.page_size(1).unwrap();
    let tables = extract_vector_tables(
        &pdf.graphics(1).unwrap(),
        &pdf.chars(1).unwrap(),
        width,
        height,
    );
    assert_eq!(tables.len(), 1);
    let table = tables[0].table.as_ref().unwrap();
    assert_eq!(table.rows[0], vec!["Scenario", "Units", "Revenue"]);
    assert_eq!(table.rows[1], vec!["Base", "58 000", "4.1M"]);
    assert_eq!(table.rows[2], vec!["Upside", "64 500", "4.6M"]);
    assert_eq!(table.cells[1][2].as_ref().unwrap().text, "4.1M");
}

#[test]
fn rowspans_treat_missing_horizontal_rules_as_merged_cells() {
    let g = vec![
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 200.0, 0.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 50.0, 200.0, 50.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 100.0, 200.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 0.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 0.0, 100.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [200.0, 0.0, 200.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let chars = vec![
        ch("A", 10.0, 15.0, 10.0),
        ch("B", 110.0, 15.0, 10.0),
        ch("C", 110.0, 65.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.col_edges, vec![0.0, 100.0, 200.0]);
    assert_eq!(t.row_edges, vec![0.0, 50.0, 100.0]);
    assert_eq!(t.cells.len(), 2);
    let merged = t.cells[0][0].as_ref().unwrap();
    assert_eq!(merged.rowspan, 2);
    assert_eq!(merged.colspan, 1);
    assert_eq!(merged.bbox, Some([0.0, 0.0, 100.0, 100.0]));
    assert_eq!(merged.text, "A");
    assert!(t.cells[1][0].is_none());
    assert_eq!(t.cells[0][1].as_ref().unwrap().text, "B");
    assert_eq!(t.cells[0][1].as_ref().unwrap().rowspan, 1);
    assert_eq!(t.cells[1][1].as_ref().unwrap().text, "C");
    assert_eq!(t.rows[0], vec!["A", "B"]);
    assert_eq!(t.rows[1], vec!["", "C"]);
}

#[test]
fn thin_filled_strips_are_rules_and_white_fills_are_ignored() {
    let g = vec![
        prim(
            GraphicKind::Rect,
            [0.0, 0.0, 200.0, 1.0],
            "",
            "#000000",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [0.0, 49.5, 200.0, 50.5],
            "",
            "#000000",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [0.0, 99.0, 200.0, 100.0],
            "",
            "#000000",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [0.0, 0.0, 1.0, 100.0],
            "",
            "#000000",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [99.5, 0.0, 100.5, 100.0],
            "",
            "#000000",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [199.0, 0.0, 200.0, 100.0],
            "",
            "#000000",
            0.0,
        ),
        // White fill/strip must not create boundaries or cell backgrounds.
        prim(
            GraphicKind::Rect,
            [0.0, 24.5, 200.0, 25.5],
            "",
            "#FFFFFF",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [0.0, 0.0, 200.0, 100.0],
            "",
            "#FAFAFA",
            0.0,
        ),
    ];
    let chars = vec![
        ch("A", 10.0, 15.0, 10.0),
        ch("B", 110.0, 15.0, 10.0),
        ch("C", 10.0, 65.0, 10.0),
        ch("D", 110.0, 65.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows, vec![vec!["A", "B"], vec!["C", "D"]]);
    assert_eq!(t.col_edges, vec![0.5, 100.0, 199.5]);
    assert_eq!(t.row_edges, vec![0.5, 50.0, 99.5]);
    assert_eq!(t.border_color, "#000000");
    assert_eq!(t.border_width, 1.0);
    assert_eq!(t.cells[0][0].as_ref().unwrap().fill, "");
}

#[test]
fn single_stroked_frame_is_not_a_table() {
    let g = vec![prim(
        GraphicKind::Rect,
        [50.0, 50.0, 250.0, 150.0],
        "#000000",
        "",
        1.0,
    )];
    assert!(extract_vector_tables(&g, &[], 595.0, 842.0).is_empty());
}

#[test]
fn cell_text_keeps_visual_lines_runs_and_alignment() {
    let g = vec![
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 200.0, 0.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 50.0, 200.0, 50.0],
            "#000000",
            "",
            0.5,
        ),
        prim(GraphicKind::Line, [0.0, 0.0, 0.0, 50.0], "#000000", "", 0.5),
        prim(
            GraphicKind::Line,
            [100.0, 0.0, 100.0, 50.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [200.0, 0.0, 200.0, 50.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let mut chars = Vec::new();
    for (text, x) in [("H", 10.0), ("e", 15.0), ("l", 20.0)] {
        chars.push(ch(text, x, 10.0, 10.0));
    }
    for (text, x) in [("l", 25.0), ("o", 30.0)] {
        let mut value = ch(text, x, 10.0, 10.0);
        value.font_name = "Helvetica-Bold".into();
        value.bold = true;
        chars.push(value);
    }
    chars.push(ch("C", 10.0, 28.0, 10.0));
    chars.push(ch("D", 15.0, 28.0, 10.0));
    chars.push(ch("X", 147.0, 20.0, 10.0));

    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    let left = t.cells[0][0].as_ref().unwrap();
    assert_eq!(left.text, "Hello\nCD");
    assert_eq!(left.font_name, "Arial");
    assert_eq!(left.font_size, 10.0);
    assert!(!left.bold);
    assert_eq!(left.align, "left");
    assert_eq!(left.pad_left, 10.0);
    assert_eq!(left.runs.len(), 4);
    assert_eq!(left.runs[0].text, "Hel");
    assert!(!left.runs[0].bold);
    assert_eq!(left.runs[1].text, "lo");
    assert!(left.runs[1].bold);
    assert_eq!(left.runs[2].text, " ");
    assert!(left.runs[2].font_name.is_empty() && left.runs[2].font_size == 0.0);
    assert_eq!(left.runs[3].text, "CD");

    let right = t.cells[0][1].as_ref().unwrap();
    assert_eq!(right.text, "X");
    assert_eq!(right.align, "center");
    assert_eq!(right.pad_left, 47.0);
    assert_eq!(right.pad_right, 48.0);
    assert_eq!(right.pad_top, 20.0);
    assert_eq!(right.pad_bottom, 20.0);
}

#[test]
fn form_grid_fixture_extracts_separate_grids_merges_partial_borders_and_gaps() {
    let pdf = PdfDoc::open(&fixture("form_grid.pdf")).unwrap();
    let tables = extract_vector_tables(
        &pdf.graphics(0).unwrap(),
        &pdf.chars(0).unwrap(),
        595.28,
        841.89,
    );
    // A (merged grid), B (partial border), C (caption + boxed digits), D (vertical header).
    assert_eq!(tables.len(), 4);
    let a = tables[0].table.as_ref().unwrap();
    assert_eq!(a.rows.len(), 3);
    assert_eq!(a.rows[0], vec!["Item", "Qty", "Notes"]);
    assert_eq!(a.rows[1], vec!["Widget", "12", ""]);
    assert_eq!(a.rows[2], vec!["Total", "", "42"]);
    // Missing horizontal rule over column 2 merges rows 0-1.
    let notes = a.cells[0][2].as_ref().unwrap();
    assert_eq!(notes.rowspan, 2);
    assert_eq!(notes.colspan, 1);
    assert_eq!(notes.text, "Notes");
    assert!(a.cells[1][2].is_none());
    // Missing vertical rule between columns 0-1 in row 2 merges them.
    let total = a.cells[2][0].as_ref().unwrap();
    assert_eq!(total.colspan, 2);
    assert_eq!(total.rowspan, 1);
    assert_eq!(total.text, "Total");
    assert!(a.cells[2][1].is_none());
    // Blue header fill kept; unstroked white cell overlay ignored.
    assert_eq!(a.cells[0][0].as_ref().unwrap().fill, "#DBEAFE");
    assert_eq!(a.cells[1][1].as_ref().unwrap().fill, "");
    assert_eq!(a.cells[2][2].as_ref().unwrap().text, "42");

    let b = tables[1].table.as_ref().unwrap();
    assert_eq!(b.rows.len(), 3);
    assert_eq!(b.rows[0], vec!["Code", "Type"]);
    assert_eq!(b.rows[1], vec!["A", "Alpha"]);
    assert_eq!(b.rows[2], vec!["B", "Beta"]);
    assert_eq!(b.col_edges.len(), 3);
    assert!((b.col_edges[0] - 350.0).abs() < 0.2);
    assert!((b.col_edges[1] - 450.0).abs() < 0.2);
    assert!((b.col_edges[2] - 560.0).abs() < 0.2);

    let c = tables[2].table.as_ref().unwrap();
    assert_eq!(c.rows.len(), 2);
    assert_eq!(c.rows[0][0], "Reference number");
    assert_eq!(c.rows[1], vec!["1", "2", "3", "4", "5", "6", "7"]);
    // The caption cell spans all seven columns above the digit boxes.
    let caption = c.cells[0][0].as_ref().unwrap();
    assert_eq!(caption.colspan, 7);
    assert_eq!(caption.text, "Reference number");
    assert!(c.cells[0][1].is_none());
    assert_eq!(c.cells[1][6].as_ref().unwrap().text, "7");

    let d = tables[3].table.as_ref().unwrap();
    assert_eq!(d.rows.len(), 2);
    assert_eq!(d.rows[0], vec!["Metric", "2025", "2026"]);
    assert_eq!(d.rows[1], vec!["Revenue", "10", "12"]);
    let rotated = d.cells[0][0].as_ref().unwrap();
    assert_eq!(rotated.rotation, 90.0);
    assert_eq!(rotated.text, "Metric");
}

#[test]
fn partial_border_grid_needs_only_one_internal_divider() {
    let g = vec![
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 200.0, 0.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 30.0, 200.0, 30.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 60.0, 200.0, 60.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 0.0, 100.0, 60.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let chars = vec![
        ch("A", 10.0, 10.0, 10.0),
        ch("B", 110.0, 10.0, 10.0),
        ch("C", 10.0, 40.0, 10.0),
        ch("D", 110.0, 40.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows, vec![vec!["A", "B"], vec!["C", "D"]]);
    assert_eq!(t.col_edges, vec![0.0, 100.0, 200.0]);
    assert_eq!(t.row_edges, vec![0.0, 30.0, 60.0]);
}

#[test]
fn split_ruled_groups_when_outer_vertical_boundary_changes() {
    // Three stacked form sections sharing the left border: the right
    // boundary moves from x=70 to x=40 to an open right edge at x=100.
    let g = vec![
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 100.0, 0.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 20.0, 100.0, 20.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 40.0, 100.0, 40.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 60.0, 100.0, 60.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 80.0, 100.0, 80.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 100.0, 100.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 120.0, 100.0, 120.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 0.0, 120.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [70.0, 0.0, 70.0, 40.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [40.0, 40.0, 40.0, 80.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [82.0, 80.0, 82.0, 120.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let chars = vec![
        ch("A", 10.0, 8.0, 10.0),
        ch("B", 75.0, 8.0, 10.0),
        ch("C", 10.0, 28.0, 10.0),
        ch("D", 75.0, 28.0, 10.0),
        ch("E", 10.0, 48.0, 10.0),
        ch("F", 45.0, 48.0, 10.0),
        ch("G", 10.0, 68.0, 10.0),
        ch("H", 45.0, 68.0, 10.0),
        ch("I", 10.0, 88.0, 10.0),
        ch("J", 86.0, 88.0, 10.0),
        ch("K", 10.0, 108.0, 10.0),
        ch("L", 86.0, 108.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 3);
    let first = tables[0].table.as_ref().unwrap();
    assert_eq!(first.rows, vec![vec!["A", "B"], vec!["C", "D"]]);
    assert_eq!(first.col_edges, vec![0.0, 70.0, 100.0]);
    let second = tables[1].table.as_ref().unwrap();
    assert_eq!(second.rows, vec![vec!["E", "F"], vec!["G", "H"]]);
    assert_eq!(second.col_edges, vec![0.0, 40.0, 100.0]);
    let third = tables[2].table.as_ref().unwrap();
    assert_eq!(third.rows, vec![vec!["I", "J"], vec!["K", "L"]]);
    assert_eq!(third.col_edges, vec![0.0, 82.0, 100.0]);
}

#[test]
fn caption_and_digit_boxes_separated_by_a_small_gap_stay_one_table() {
    let mut g = vec![prim(
        GraphicKind::Rect,
        [0.0, 0.0, 200.0, 12.0],
        "#000000",
        "",
        0.5,
    )];
    for index in 0..5 {
        let x0 = f64::from(index) * 40.0;
        g.push(prim(
            GraphicKind::Rect,
            [x0, 14.0, x0 + 40.0, 36.0],
            "#000000",
            "",
            0.5,
        ));
    }
    let chars = vec![
        ch("Code", 5.0, 2.0, 8.0),
        ch("1", 15.0, 20.0, 10.0),
        ch("2", 55.0, 20.0, 10.0),
        ch("3", 95.0, 20.0, 10.0),
        ch("4", 135.0, 20.0, 10.0),
        ch("5", 175.0, 20.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows.len(), 2);
    assert_eq!(t.rows[0][0], "Code");
    assert_eq!(t.rows[1], vec!["1", "2", "3", "4", "5"]);
    assert_eq!(t.cells[0][0].as_ref().unwrap().colspan, 5);
}

#[test]
fn borderless_table_fixture_is_detected_from_aligned_columns() {
    let pdf = PdfDoc::open(&fixture("borderless_table.pdf")).unwrap();
    let tables = extract_vector_tables(
        &pdf.graphics(0).unwrap(),
        &pdf.chars(0).unwrap(),
        595.28,
        841.89,
    );
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows.len(), 5);
    assert_eq!(t.rows[0], vec!["Region", "Q1", "Q2", "Q3", "Q4"]);
    assert_eq!(t.rows[1], vec!["EMEA", "12.4", "14.1", "15.0", "16.2"]);
    assert_eq!(t.rows[4], vec!["Total", "38.8", "42.5", "44.7", "47.3"]);
    assert_eq!(t.cells[1][1].as_ref().unwrap().align, "right");
    assert!(t.col_edges.len() >= 6);
    assert_eq!(t.row_edges.len(), 6);
    assert_eq!(t.border_color, "");
}

#[test]
fn prose_letterhead_underline_and_two_column_pages_have_no_tables() {
    for name in ["prose_no_tables.pdf", "corpus/02_two_column.pdf"] {
        let pdf = PdfDoc::open(&fixture(name)).unwrap();
        let (width, height) = pdf.page_size(0).unwrap();
        let tables = extract_vector_tables(
            &pdf.graphics(0).unwrap(),
            &pdf.chars(0).unwrap(),
            width,
            height,
        );
        assert!(tables.is_empty(), "{name}: {tables:?}");
    }
    // A single rule or underline with prose around it is not a table.
    let g = vec![
        prim(
            GraphicKind::Line,
            [50.0, 100.0, 300.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [50.0, 200.0, 180.0, 200.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let chars = vec![
        ch("Heading", 50.0, 80.0, 10.0),
        ch("Body", 50.0, 120.0, 10.0),
        ch("text", 90.0, 120.0, 10.0),
    ];
    assert!(extract_vector_tables(&g, &chars, 595.0, 842.0).is_empty());
}

#[test]
fn vertical_cell_glyphs_report_bottom_to_top_rotation() {
    let g = vec![
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 200.0, 0.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 100.0, 200.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 0.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 0.0, 100.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [200.0, 0.0, 200.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    // Content stream draws the header bottom-to-top: 90 degrees. Real PDFium
    // marks these glyphs rotated, so the body line builder skips them.
    let make_rotated = |text: &str, top: f64| {
        let mut glyph = ch(text, 48.0, top, 10.0);
        glyph.rotated = true;
        glyph
    };
    let chars = vec![
        make_rotated("T", 80.0),
        make_rotated("o", 68.0),
        make_rotated("t", 56.0),
        make_rotated("a", 44.0),
        make_rotated("l", 32.0),
        ch("4", 130.0, 40.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    let cell = t.cells[0][0].as_ref().unwrap();
    assert_eq!(cell.rotation, 90.0);
    assert_eq!(cell.text, "Total");
    assert_eq!(cell.runs[0].text, "Total");
    assert_eq!(t.rows[0], vec!["Total", "4"]);
}
