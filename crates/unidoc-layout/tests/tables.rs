use std::path::PathBuf;
use unidoc_layout::tables::extract_vector_tables;
use unidoc_model::BlockKind;
use unidoc_pdf::PdfDoc;
use unidoc_types::{GraphicKind, GraphicPrimitive, PdfChar};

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
        polyline: Vec::new(),
    }
}
fn ch(text: &str, x: f64, top: f64, size: f64) -> PdfChar {
    PdfChar {
        text: text.into(),
        bbox: [x, top, x + size * 0.5, top + size],
        baseline: 0.0,
        font_name: "Helvetica".into(),
        font_size: size,
        bold: false,
        italic: false,
        underline: false,
        color: "#000000".into(),
        rotated: false,
        rotation: 0.0,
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
fn split_ruled_form_sections_when_rule_widths_change() {
    // Three stacked form sections sharing the full-height left border; their
    // supporting horizontal rules have genuinely distinct outer widths
    // (0..70, 0..40, 0..100), as in the W-9 form's field blocks.
    let g = vec![
        prim(GraphicKind::Line, [0.0, 0.0, 70.0, 0.0], "#000000", "", 0.5),
        prim(
            GraphicKind::Line,
            [0.0, 20.0, 70.0, 20.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 40.0, 70.0, 40.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 60.0, 40.0, 60.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 80.0, 40.0, 80.0],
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
            [35.0, 0.0, 35.0, 40.0],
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
            [20.0, 40.0, 20.0, 80.0],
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
            [50.0, 100.0, 50.0, 120.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let chars = vec![
        ch("A", 5.0, 5.0, 8.0),
        ch("B", 40.0, 5.0, 8.0),
        ch("C", 5.0, 25.0, 8.0),
        ch("D", 40.0, 25.0, 8.0),
        ch("E", 5.0, 45.0, 8.0),
        ch("F", 25.0, 45.0, 8.0),
        ch("G", 5.0, 65.0, 8.0),
        ch("H", 25.0, 65.0, 8.0),
        ch("I", 5.0, 85.0, 8.0),
        ch("J", 5.0, 105.0, 8.0),
        ch("K", 55.0, 105.0, 8.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 3);
    let first = tables[0].table.as_ref().unwrap();
    assert_eq!(first.rows, vec![vec!["A", "B"], vec!["C", "D"]]);
    assert_eq!(first.col_edges, vec![0.0, 35.0, 70.0]);
    let second = tables[1].table.as_ref().unwrap();
    assert_eq!(second.rows.len(), 3);
    assert_eq!(second.rows[0], vec!["E", "F"]);
    assert_eq!(second.rows[1], vec!["G", "H"]);
    assert_eq!(second.rows[2][0], "I");
    assert_eq!(second.col_edges, vec![0.0, 20.0, 40.0]);
    let third = tables[2].table.as_ref().unwrap();
    assert_eq!(third.rows, vec![vec!["J", "K"]]);
    assert_eq!(third.col_edges, vec![0.0, 50.0, 100.0]);
}

#[test]
fn partial_border_table_with_only_one_outer_vertical_is_not_split() {
    // Open right edge + a colspan row missing the only internal divider: the
    // active vertical set changes, but the horizontal extent is constant, so
    // this is one table with a merged cell.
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
            [0.0, 20.0, 200.0, 20.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 40.0, 200.0, 40.0],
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
        prim(GraphicKind::Line, [0.0, 0.0, 0.0, 60.0], "#000000", "", 0.5),
        prim(
            GraphicKind::Line,
            [100.0, 0.0, 100.0, 20.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 40.0, 100.0, 60.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let chars = vec![
        ch("A", 10.0, 5.0, 10.0),
        ch("B", 110.0, 5.0, 10.0),
        ch("C", 10.0, 25.0, 10.0),
        ch("D", 10.0, 45.0, 10.0),
        ch("E", 110.0, 45.0, 10.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows.len(), 3);
    assert_eq!(t.cells[1][0].as_ref().unwrap().colspan, 2);
    assert!(t.cells[1][1].is_none());
}

#[test]
fn partial_outer_table_fixture_stays_one_table_with_merged_cells() {
    let pdf = PdfDoc::open(&fixture("partial_outer_table.pdf")).unwrap();
    let tables = extract_vector_tables(
        &pdf.graphics(0).unwrap(),
        &pdf.chars(0).unwrap(),
        595.28,
        841.89,
    );
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.rows.len(), 7);
    assert_eq!(t.col_edges, vec![80.0, 160.0, 240.0, 320.0, 400.0, 500.0]);
    assert_eq!(t.rows[0], vec!["Layer", "Output", "Small", "Base", "Wide"]);
    assert_eq!(t.cells[1][2].as_ref().unwrap().colspan, 3);
    assert_eq!(t.rows[2][0], "conv2");
    assert_eq!(t.cells[6][3].as_ref().unwrap().colspan, 2);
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
fn short_cell_three_column_layout_fixture_is_not_a_table() {
    let pdf = PdfDoc::open(&fixture("short_cells_layout.pdf")).unwrap();
    let tables = extract_vector_tables(
        &pdf.graphics(0).unwrap(),
        &pdf.chars(0).unwrap(),
        595.28,
        841.89,
    );
    assert!(tables.is_empty(), "{tables:?}");
}

#[test]
fn plot_axes_gridlines_and_data_curves_are_not_a_table() {
    let mut g = vec![
        // White stroked plot frame (invisible on white paper).
        prim(
            GraphicKind::Rect,
            [100.0, 100.0, 300.0, 220.0],
            "#FFFFFF",
            "",
            0.5,
        ),
        // Left plot axis and horizontal grid lines.
        prim(
            GraphicKind::Line,
            [100.0, 100.0, 100.0, 200.0],
            "#000000",
            "",
            0.4,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 120.0, 300.0, 120.0],
            "#000000",
            "",
            0.4,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 140.0, 300.0, 140.0],
            "#000000",
            "",
            0.4,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 160.0, 300.0, 160.0],
            "#000000",
            "",
            0.4,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 180.0, 300.0, 180.0],
            "#000000",
            "",
            0.4,
        ),
        prim(
            GraphicKind::Line,
            [100.0, 200.0, 300.0, 200.0],
            "#000000",
            "",
            0.4,
        ),
    ];
    // Tick marks and chart data polylines/diagonals crossing the grid.
    for x in [150.0, 200.0, 250.0] {
        g.push(prim(
            GraphicKind::Line,
            [x, 190.0, x, 200.0],
            "#000000",
            "",
            0.4,
        ));
    }
    for index in 0..10 {
        let offset = f64::from(index) * 2.0;
        g.push(prim(
            GraphicKind::Line,
            [110.0 + offset, 195.0, 280.0, 115.0 + offset],
            "#FF0000",
            "",
            1.0,
        ));
    }
    let chars = vec![
        ch("60", 110.0, 122.0, 8.0),
        ch("50", 110.0, 142.0, 8.0),
        ch("40", 110.0, 162.0, 8.0),
    ];
    assert!(extract_vector_tables(&g, &chars, 595.0, 842.0).is_empty());
}

#[test]
fn white_stroked_frame_is_not_a_rule_boundary() {
    let g = vec![
        prim(
            GraphicKind::Rect,
            [0.0, 0.0, 200.0, 100.0],
            "#FFFFFF",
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
    ];
    let chars = vec![ch("A", 10.0, 10.0, 10.0), ch("B", 10.0, 65.0, 10.0)];
    assert!(extract_vector_tables(&g, &chars, 595.0, 842.0).is_empty());
}

#[test]
fn diagram_boxes_with_arrow_curves_are_not_a_table() {
    let g = vec![
        // Two stacked boxes of a residual-block diagram connected by an arrow
        // line; the boxes and arrow curves form a 3-row grid without filtering.
        prim(
            GraphicKind::Rect,
            [100.0, 100.0, 200.0, 120.0],
            "#020304",
            "#FFFFFF",
            0.7,
        ),
        prim(
            GraphicKind::Rect,
            [100.0, 130.0, 200.0, 150.0],
            "#020304",
            "#FFFFFF",
            0.7,
        ),
        prim(
            GraphicKind::Line,
            [150.0, 120.0, 150.0, 130.0],
            "#020304",
            "",
            0.7,
        ),
        prim(
            GraphicKind::Curve,
            [148.0, 118.0, 152.0, 122.0],
            "#020304",
            "",
            0.7,
        ),
        prim(
            GraphicKind::Line,
            [146.0, 116.0, 154.0, 124.0],
            "#020304",
            "",
            0.7,
        ),
        prim(
            GraphicKind::Line,
            [146.0, 124.0, 154.0, 116.0],
            "#020304",
            "",
            0.7,
        ),
        prim(
            GraphicKind::Curve,
            [148.0, 128.0, 152.0, 132.0],
            "#020304",
            "",
            0.7,
        ),
    ];
    let chars = vec![
        ch("weight", 110.0, 105.0, 9.0),
        ch("layer", 150.0, 105.0, 9.0),
        ch("relu", 110.0, 135.0, 9.0),
    ];
    assert!(extract_vector_tables(&g, &chars, 595.0, 842.0).is_empty());
}

#[test]
fn stacked_horizontal_cell_text_is_not_rotated() {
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
            [0.0, 100.0, 100.0, 100.0],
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
            [20.0, 0.0, 20.0, 100.0],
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
    ];
    // Two stacked, horizontally centered lines ("№" / "п/п") in a narrow
    // cell; a slash's different ink box must not look like vertical text.
    let mut chars = Vec::new();
    let mut put = |text: &str, x: f64, top: f64, bottom: f64| {
        let mut glyph = ch(text, x, top, 5.8);
        glyph.bbox = [x, top, x + 1.6, bottom];
        chars.push(glyph);
    };
    put("№", 9.2, 10.0, 15.0);
    put("п", 7.6, 20.0, 25.0);
    put("/", 9.4, 18.5, 25.0);
    put("п", 11.1, 20.0, 25.0);
    chars.push(ch("X", 50.0, 40.0, 5.8));
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    let cell = t.cells[0][0].as_ref().unwrap();
    assert_eq!(cell.rotation, 0.0);
    assert_eq!(cell.align, "center");
}

#[test]
fn vertical_multiline_cell_glyphs_report_rotation() {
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
    // Two side-by-side wrapped vertical lines, each written bottom-to-top.
    let mut chars = Vec::new();
    for (column, x) in [(0, 30.0), (1, 45.0)] {
        for (row, y) in [(0, 90.0), (1, 79.0), (2, 68.0), (3, 57.0)] {
            let mut glyph = ch("A", x, y, 10.0);
            glyph.bbox = [x, y, x + 6.0, y + 6.0];
            glyph.rotated = true;
            glyph.text = ((b'A' + (column * 4 + row) as u8) as char).to_string();
            chars.push(glyph);
        }
    }
    chars.push(ch("4", 130.0, 40.0, 10.0));
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    let cell = t.cells[0][0].as_ref().unwrap();
    assert_eq!(cell.rotation, 90.0);
    assert_eq!(cell.text, "ABCD\nEFGH");
    // Wrapped vertical header lines are separate visual lines (space spacer
    // run between them), not concatenated into a single word.
    assert_eq!(cell.runs[0].text, "ABCD");
    assert_eq!(cell.runs[2].text, "EFGH");
}

#[test]
fn justified_multiline_cell_is_not_center_aligned() {
    let g = vec![
        prim(
            GraphicKind::Line,
            [0.0, 0.0, 400.0, 0.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [0.0, 100.0, 400.0, 100.0],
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
            [200.0, 0.0, 200.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
        prim(
            GraphicKind::Line,
            [400.0, 0.0, 400.0, 100.0],
            "#000000",
            "",
            0.5,
        ),
    ];
    let mut chars = Vec::new();
    // Left cell: two full-width lines and a short last line sharing the left
    // edge -> justified, although the outer text gaps are symmetric.
    for top in [10.0, 30.0] {
        for x in [10.0, 70.0, 130.0, 185.0] {
            chars.push(ch("A", x, top, 10.0));
        }
    }
    for x in [10.0, 30.0, 50.0] {
        chars.push(ch("B", x, 50.0, 10.0));
    }
    // Right cell: both lines share the same centre, different widths.
    for x in (280..=315).step_by(5) {
        chars.push(ch("C", x as f64, 10.0, 10.0));
    }
    for x in (265..=330).step_by(5) {
        chars.push(ch("D", x as f64, 30.0, 10.0));
    }
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    let left = t.cells[0][0].as_ref().unwrap();
    let right = t.cells[0][1].as_ref().unwrap();
    assert_eq!(left.align, "justify", "{left:?}");
    assert_eq!(right.align, "center", "{right:?}");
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

fn hline(x0: f64, y: f64, x1: f64) -> GraphicPrimitive {
    prim(GraphicKind::Line, [x0, y, x1, y], "#000000", "", 0.5)
}

fn vline(x: f64, y0: f64, y1: f64) -> GraphicPrimitive {
    prim(GraphicKind::Line, [x, y0, x, y1], "#000000", "", 0.5)
}

fn rotated_char(text: &str, x0: f64, top: f64) -> PdfChar {
    PdfChar {
        text: text.into(),
        bbox: [x0, top, x0 + 8.0, top + 4.0],
        baseline: 0.0,
        font_name: "Helvetica".into(),
        font_size: 8.0,
        bold: false,
        italic: false,
        underline: false,
        color: "#000000".into(),
        rotated: true,
        rotation: 90.0,
    }
}

#[test]
fn table_fragments_rejoin_across_full_width_section_rows() {
    let g = vec![
        hline(0.0, 10.0, 200.0),
        hline(0.0, 30.0, 200.0),
        vline(0.0, 10.0, 30.0),
        vline(100.0, 10.0, 30.0),
        vline(200.0, 10.0, 30.0),
        hline(0.0, 50.0, 200.0),
        hline(0.0, 70.0, 200.0),
        hline(0.0, 90.0, 200.0),
        vline(0.0, 50.0, 90.0),
        vline(100.0, 50.0, 90.0),
        vline(200.0, 50.0, 90.0),
    ];
    let chars = vec![
        ch("A", 10.0, 15.0, 8.0),
        ch("B", 110.0, 15.0, 8.0),
        ch("S", 80.0, 36.0, 8.0),
        ch("C", 10.0, 55.0, 8.0),
        ch("D", 110.0, 55.0, 8.0),
        ch("E", 10.0, 75.0, 8.0),
        ch("F", 110.0, 75.0, 8.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1, "{tables:?}");
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.row_edges, vec![10.0, 30.0, 50.0, 70.0, 90.0]);
    assert_eq!(t.rows.len(), 4);
    assert_eq!(t.rows[0], vec!["A", "B"]);
    assert_eq!(t.rows[1][0], "S");
    assert_eq!(t.rows[2], vec!["C", "D"]);
    assert_eq!(t.rows[3], vec!["E", "F"]);
    let section = t.cells[1][0].as_ref().unwrap();
    assert_eq!(section.colspan, 2);
    assert!(t.cells[1][1].is_none());
}

#[test]
fn cell_fill_accumulates_multiple_background_strips() {
    let g = vec![
        hline(0.0, 0.0, 200.0),
        hline(0.0, 40.0, 200.0),
        vline(0.0, 0.0, 40.0),
        vline(100.0, 0.0, 40.0),
        vline(200.0, 0.0, 40.0),
        prim(
            GraphicKind::Rect,
            [0.0, 0.0, 100.0, 10.0],
            "",
            "#8DB3E2",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [0.0, 10.0, 100.0, 30.0],
            "",
            "#8DB3E2",
            0.0,
        ),
        prim(
            GraphicKind::Rect,
            [0.0, 30.0, 100.0, 40.0],
            "",
            "#8DB3E2",
            0.0,
        ),
    ];
    let chars = vec![ch("A", 10.0, 15.0, 8.0), ch("B", 110.0, 15.0, 8.0)];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    assert_eq!(t.cells[0][0].as_ref().unwrap().fill, "#8DB3E2");
    assert_eq!(t.cells[0][1].as_ref().unwrap().fill, "");
}

#[test]
fn sparse_chart_like_grid_is_not_a_table() {
    let mut g = Vec::new();
    for edge in 0..=5 {
        let position = f64::from(edge) * 40.0;
        g.push(hline(0.0, position, 200.0));
        g.push(vline(position, 0.0, 200.0));
    }
    let chars = vec![ch("1", 10.0, 5.0, 8.0), ch("2", 170.0, 175.0, 8.0)];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert!(
        tables.is_empty(),
        "sparse chart grid was accepted: {tables:?}"
    );
}

#[test]
fn vertical_header_text_is_ordered_by_geometry_not_content_stream() {
    let g = vec![
        hline(0.0, 0.0, 300.0),
        hline(0.0, 100.0, 300.0),
        vline(0.0, 0.0, 100.0),
        vline(30.0, 0.0, 100.0),
        vline(300.0, 0.0, 100.0),
    ];
    let chars = vec![
        rotated_char("B", 10.0, 72.0),
        rotated_char("D", 10.0, 40.0),
        rotated_char("A", 10.0, 88.0),
        rotated_char("C", 10.0, 56.0),
        ch("X", 100.0, 40.0, 8.0),
    ];
    let tables = extract_vector_tables(&g, &chars, 595.0, 842.0);
    assert_eq!(tables.len(), 1);
    let t = tables[0].table.as_ref().unwrap();
    let header = t.cells[0][0].as_ref().unwrap();
    assert_eq!(header.rotation, 90.0);
    assert_eq!(header.text, "ABCD");
    assert_eq!(t.cells[0][1].as_ref().unwrap().text, "X");
}
