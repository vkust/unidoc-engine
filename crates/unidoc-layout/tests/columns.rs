use std::path::PathBuf;
use unidoc_layout::columns::{column_ranges, detect_column_count, reading_order};
use unidoc_layout::lines::lines_from_chars;
use unidoc_model::{Block, BlockKind, TextLine};
use unidoc_pdf::PdfDoc;

fn block(text: &str, x0: f64, top: f64, x1: f64, bottom: f64) -> Block {
    Block::paragraph(text, [x0, top, x1, bottom])
}
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn two_column_reading_order_reads_left_then_right() {
    let blocks = vec![
        block("R1", 320.0, 100.0, 540.0, 112.0),
        block("L1", 50.0, 100.0, 280.0, 112.0),
        block("R2", 320.0, 200.0, 540.0, 212.0),
        block("L2", 50.0, 200.0, 280.0, 212.0),
        block("L3", 50.0, 300.0, 280.0, 312.0),
    ];
    let ordered = reading_order(blocks, 595.0);
    let texts: Vec<_> = ordered.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(texts, vec!["L1", "L2", "L3", "R1", "R2"]);
}

#[test]
fn reading_order_handles_extreme_page_width_without_oom() {
    let blocks = vec![
        block("Wide", 50.0, 100.0, 900_000_000.0, 112.0),
        block("Other", 50.0, 200.0, 500.0, 212.0),
    ];
    let start = std::time::Instant::now();
    let ordered = reading_order(blocks, 1_000_000_000.0);
    assert_eq!(ordered.len(), 2);
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn spanning_heading_and_figure_split_bands() {
    let mut fig = block("", 50.0, 180.0, 540.0, 260.0);
    fig.kind = BlockKind::Image;
    let blocks = vec![
        block("Right body", 320.0, 300.0, 540.0, 312.0),
        block("Left body", 50.0, 300.0, 280.0, 312.0),
        fig,
        block("Right intro", 320.0, 100.0, 540.0, 112.0),
        block("Left intro", 50.0, 100.0, 280.0, 112.0),
        block("Full width title", 50.0, 40.0, 540.0, 60.0),
        block("Right tail", 320.0, 400.0, 540.0, 412.0),
    ];
    let ordered = reading_order(blocks, 595.0);
    let texts: Vec<_> = ordered.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(
        texts,
        vec![
            "Full width title",
            "Left intro",
            "Right intro",
            "",
            "Left body",
            "Right body",
            "Right tail"
        ]
    );
}

#[test]
fn three_column_reading_order() {
    let blocks = vec![
        block("C2", 220.0, 100.0, 390.0, 112.0),
        block("C3", 405.0, 100.0, 560.0, 112.0),
        block("C1", 30.0, 100.0, 190.0, 112.0),
    ];
    let ordered = reading_order(blocks, 595.0);
    assert_eq!(
        ordered.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
        vec!["C1", "C2", "C3"]
    );
}

#[test]
fn detects_columns_on_corpus_fixtures() {
    for (name, expected) in [
        ("corpus/02_two_column.pdf", 2),
        ("corpus/07_three_column.pdf", 3),
    ] {
        let pdf = PdfDoc::open(&fixture(name)).unwrap();
        let lines = lines_from_chars(&pdf.chars(0).unwrap());
        assert_eq!(detect_column_count(&lines, 595.28), expected, "{name}");
    }
    let single: Vec<_> = (0..12)
        .map(|i| TextLine {
            text: format!("Single column body line number {i} with enough words."),
            bbox: [
                50.0,
                100.0 + i as f64 * 12.0,
                540.0,
                110.0 + i as f64 * 12.0,
            ],
            ..Default::default()
        })
        .collect();
    assert_eq!(detect_column_count(&single, 595.28), 1);
}

#[test]
fn column_ranges_cover_columns_and_are_empty_for_single_column() {
    let pdf = PdfDoc::open(&fixture("corpus/02_two_column.pdf")).unwrap();
    let lines = lines_from_chars(&pdf.chars(0).unwrap());
    let ranges = column_ranges(&lines, 595.28);
    assert_eq!(ranges.len(), 2);
    assert!(ranges[0].0 < ranges[0].1);
    assert!(ranges[0].1 < ranges[1].0);
    assert!(ranges[1].1 <= 595.28 + 1e-6);

    let single: Vec<_> = (0..12)
        .map(|i| TextLine {
            text: format!("Single column body line number {i} with enough words."),
            bbox: [
                50.0,
                100.0 + i as f64 * 12.0,
                540.0,
                110.0 + i as f64 * 12.0,
            ],
            ..Default::default()
        })
        .collect();
    assert!(column_ranges(&single, 595.28).is_empty());
    assert!(column_ranges(&[], 595.28).is_empty());
}

#[test]
fn single_column_order_is_by_top_then_x0_and_stable() {
    let blocks = vec![
        block("B", 100.0, 200.0, 300.0, 212.0),
        block("A2", 200.0, 100.0, 400.0, 112.0),
        block("A1", 50.0, 100.0, 180.0, 112.0),
        block("C", 50.0, 300.0, 300.0, 312.0),
    ];
    let ordered = reading_order(blocks, 595.0);
    assert_eq!(
        ordered.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
        vec!["A1", "A2", "B", "C"]
    );

    let same_key = vec![
        block("second", 50.0, 100.0, 280.0, 112.0),
        block("first", 50.0, 100.0, 280.0, 112.0),
    ];
    let ordered = reading_order(same_key, 595.0);
    assert_eq!(
        ordered.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
        vec!["second", "first"]
    );
}

#[test]
fn narrow_block_spanning_two_column_centers_is_a_splitter() {
    let mut table = block("Table", 160.0, 180.0, 440.0, 240.0);
    table.kind = BlockKind::Table;
    let mut caption = block("Figure 1. Caption", 50.0, 250.0, 540.0, 262.0);
    caption.kind = BlockKind::Caption;
    let blocks = vec![
        block("Right before", 320.0, 120.0, 540.0, 132.0),
        block("Left after", 50.0, 300.0, 280.0, 312.0),
        table,
        caption,
        block("Left before", 50.0, 100.0, 280.0, 112.0),
        block("Right after", 320.0, 300.0, 540.0, 312.0),
    ];
    let ordered = reading_order(blocks, 595.0);
    assert_eq!(
        ordered.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
        vec![
            "Left before",
            "Right before",
            "Table",
            "Figure 1. Caption",
            "Left after",
            "Right after"
        ]
    );
}

#[test]
fn three_column_order_is_column_major_within_bands() {
    let blocks = vec![
        block("R2", 405.0, 200.0, 560.0, 212.0),
        block("M1", 220.0, 100.0, 390.0, 112.0),
        block("L2", 30.0, 200.0, 190.0, 212.0),
        block("R1", 405.0, 100.0, 560.0, 112.0),
        block("L1", 30.0, 100.0, 190.0, 112.0),
        block("M2", 220.0, 200.0, 390.0, 212.0),
    ];
    let ordered = reading_order(blocks, 595.0);
    assert_eq!(
        ordered.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
        vec!["L1", "L2", "M1", "M2", "R1", "R2"]
    );
}
