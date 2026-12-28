use unidoc_layout::blocks::{
    body_size, classify_lines, heading_level, match_list_marker, separate_furniture,
};
use unidoc_model::{Block, BlockKind, TextLine, TextRun};

fn runs_text(block: &Block) -> String {
    block.runs.iter().map(|run| run.text.as_str()).collect()
}

fn line(text: &str, x0: f64, top: f64, x1: f64, size: f64, bold: bool) -> TextLine {
    let run = TextRun {
        text: text.into(),
        font_name: "Arial".into(),
        font_size: size,
        bold,
        color: "#000000".into(),
        ..Default::default()
    };
    TextLine {
        text: text.into(),
        bbox: [x0, top, x1, top + size],
        font_size: size,
        font_name: "Arial".into(),
        bold,
        color: "#000000".into(),
        runs: vec![run],
        ..Default::default()
    }
}

fn styled_line(
    text: &str,
    x0: f64,
    top: f64,
    x1: f64,
    size: f64,
    bold: bool,
    runs: Vec<TextRun>,
) -> TextLine {
    let mut value = line(text, x0, top, x1, size, bold);
    value.runs = runs;
    value
}

#[test]
fn merges_paragraph_lines_and_classifies_headings() {
    let lines = vec![
        line("Annual Service Report", 60.0, 60.0, 300.0, 20.0, true),
        line("First paragraph line one.", 50.0, 100.0, 540.0, 10.0, false),
        line(
            "continues on the next line.",
            50.0,
            113.0,
            540.0,
            10.0,
            false,
        ),
        line(
            "Second paragraph starts after a gap.",
            50.0,
            150.0,
            540.0,
            10.0,
            false,
        ),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks[0].kind, BlockKind::Heading);
    assert_eq!(blocks[0].level, 1);
    assert_eq!(blocks[0].text, "Annual Service Report");
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[1].kind, BlockKind::Paragraph);
    assert!(blocks[1]
        .text
        .contains("First paragraph line one. continues"));
    assert_eq!(blocks[1].lines.len(), 2);
    assert!(blocks.iter().all(|b| !b.ocr_line));
}

#[test]
fn short_line_then_indented_capital_starts_new_paragraph_without_period() {
    // After an inline formula is cut out, the line before it can end without a
    // period; a short previous line followed by an indented capital line still
    // begins a new paragraph (the `Полет самолета...` paragraph after
    // `которой устанавливается равенство [formula]`).
    let lines = vec![
        line(
            "которой устанавливается равенство",
            70.9,
            113.9,
            223.0,
            10.0,
            false,
        ),
        line(
            "Полет самолета на первых режимах выполняется",
            106.6,
            128.1,
            538.5,
            10.0,
            false,
        ),
        line(
            "установившимся ламинарным воздушным потоком.",
            70.9,
            139.9,
            538.5,
            10.0,
            false,
        ),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 2, "blocks: {blocks:?}");
    assert_eq!(blocks[0].text, "которой устанавливается равенство");
    assert!(blocks[1].text.starts_with("Полет самолета"));
}

#[test]
fn bold_numbered_section_line_is_heading_not_bullet() {
    let lines = vec![line("2. Цели и задачи", 73.9, 580.0, 176.8, 10.9, true)];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].kind, BlockKind::Heading);
    assert_eq!(blocks[0].text, "2. Цели и задачи");
    assert!(blocks[0].marker.is_empty());
}

#[test]
fn bullet_continuation_stops_at_left_margin_paragraph() {
    let lines = vec![
        line("• item one starts here", 104.0, 100.0, 550.0, 11.0, false),
        line("continued continuation;", 120.0, 113.0, 550.0, 11.0, false),
        line("1.2. Next body paragraph", 83.0, 130.0, 550.0, 11.0, false),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 2, "blocks: {blocks:?}");
    assert_eq!(blocks[0].kind, BlockKind::Bullet);
    assert_eq!(blocks[0].lines.len(), 2);
    assert!(blocks[1].text.starts_with("1.2."));
}

#[test]
fn list_markers_and_non_lists() {
    assert_eq!(
        match_list_marker("• Replace the form"),
        Some(("•".into(), "Replace the form".into()))
    );
    assert_eq!(
        match_list_marker("1. First item"),
        Some(("1.".into(), "First item".into()))
    );
    assert_eq!(
        match_list_marker("а) letter item"),
        Some(("а)".into(), "letter item".into()))
    );
    assert!(match_list_marker("-5 градусов").is_none());
    assert!(match_list_marker("*Equal contribution").is_none());
    assert!(match_list_marker("— Привет, — сказал он").is_none());
    let blocks = classify_lines(
        &[line("• Replace the form", 50.0, 100.0, 300.0, 10.0, false)],
        595.0,
        842.0,
    );
    assert_eq!(blocks[0].kind, BlockKind::Bullet);
    assert_eq!(blocks[0].marker, "•");
    assert_eq!(blocks[0].text, "Replace the form");
    assert_eq!(runs_text(&blocks[0]), "Replace the form");
    assert_eq!(blocks[0].align, "left");
}

#[test]
fn heading_levels_captions_and_bold_short_lines() {
    assert_eq!(heading_level("2.1 Details", 3), 2);
    assert_eq!(heading_level("2.1.3 Deep", 3), 3);
    assert_eq!(heading_level("ГЛАВА 2", 3), 1);
    let lines = vec![
        line("Body text goes here.", 50.0, 100.0, 400.0, 10.0, false),
        line("2.1 Details", 50.0, 130.0, 200.0, 13.0, true),
        line("Table 1. Results", 50.0, 160.0, 200.0, 8.5, false),
        line("Important note", 50.0, 190.0, 200.0, 10.0, true),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!((blocks[1].kind, blocks[1].level), (BlockKind::Heading, 2));
    assert_eq!(blocks[2].kind, BlockKind::Caption);
    assert_eq!((blocks[3].kind, blocks[3].level), (BlockKind::Heading, 3));
}

#[test]
fn repeated_edge_headers_and_page_numbers_go_to_furniture() {
    let body = |p: usize| {
        vec![
            line(
                &format!("Annual Report 202{}", p),
                200.0,
                20.0,
                400.0,
                8.0,
                false,
            ),
            line("Main body paragraph.", 50.0, 300.0, 500.0, 10.0, false),
            line(&format!("{}", p + 1), 290.0, 810.0, 305.0, 9.0, false),
        ]
    };
    let (cleaned, furniture) =
        separate_furniture(vec![body(0), body(1), body(2)], &[842.0, 842.0, 842.0]);
    assert!(cleaned.iter().all(|p| p.len() == 1));
    assert!(furniture.iter().all(|p| p.len() == 2));
    assert!(furniture[0].iter().all(|b| b.kind == BlockKind::Footer));
    assert!(furniture[0][0].text.starts_with("Annual Report"));
    assert_eq!(furniture[0][0].align, "left");
    assert_eq!(furniture[0][0].font_size, 8.0);
    assert_eq!(furniture[0][0].bbox, [200.0, 20.0, 400.0, 28.0]);
    assert_eq!(furniture[0][1].text, "1");
}

#[test]
fn list_marker_edge_cases_follow_ingest_rules() {
    assert_eq!(
        match_list_marker("2) Second step"),
        Some(("2)".into(), "Second step".into()))
    );
    assert_eq!(
        match_list_marker("10. Tenth step"),
        Some(("10.".into(), "Tenth step".into()))
    );
    assert_eq!(
        match_list_marker("A) Upper letter"),
        Some(("A)".into(), "Upper letter".into()))
    );
    assert_eq!(
        match_list_marker("- item"),
        Some(("•".into(), "item".into()))
    );
    assert_eq!(
        match_list_marker("– item"),
        Some(("•".into(), "item".into()))
    );
    assert_eq!(
        match_list_marker("— list item"),
        Some(("•".into(), "list item".into()))
    );
    assert_eq!(
        match_list_marker("* item"),
        Some(("*".into(), "item".into()))
    );
    assert_eq!(
        match_list_marker("•Replace"),
        Some(("•".into(), "Replace".into()))
    );
    assert!(match_list_marker("1234. Too many digits").is_none());
    assert!(match_list_marker("A. B. Surname").is_none());
    assert!(match_list_marker("—").is_none());
    assert!(match_list_marker("   ").is_none());
    assert!(match_list_marker("2 Second item").is_none());
}

#[test]
fn heading_level_rules_beyond_subsections() {
    assert_eq!(heading_level("ANNUAL SERVICE REPORT", 3), 1);
    assert_eq!(heading_level("A. B. REPORT", 2), 2);
    assert_eq!(heading_level("СОДЕРЖАНИЕ", 3), 1);
    assert_eq!(heading_level("БИБЛИОГРАФИЧЕСКИЙ СПИСОК", 3), 1);
    assert_eq!(heading_level("1.2.3.4.5 Deep", 3), 4);
    assert_eq!(heading_level("2.1Details", 2), 2);
    assert_eq!(heading_level("SHORT", 2), 2);
    assert_eq!(heading_level("Chapter One", 3), 1);
    assert_eq!(heading_level("ГЛАВАТЬ", 2), 2);
    assert_eq!(heading_level("Title", 0), 3);
    assert_eq!(heading_level("Title", 7), 3);
}

#[test]
fn body_size_is_modal_size_weighted_by_characters() {
    assert_eq!(body_size(&[]), 10.0);
    let lines = vec![
        line("Tiny", 0.0, 0.0, 20.0, 18.0, false),
        line(
            "This is a much longer line of body text.",
            0.0,
            20.0,
            300.0,
            10.0,
            false,
        ),
        line("Another regular line.", 0.0, 35.0, 200.0, 10.0, false),
    ];
    assert_eq!(body_size(&lines), 10.0);
    let tied = vec![
        line("AAAA", 0.0, 0.0, 20.0, 12.0, false),
        line("BBBB", 0.0, 20.0, 20.0, 14.0, false),
    ];
    assert_eq!(body_size(&tied), 12.0);
}

#[test]
fn justifies_paragraphs_and_detects_first_line_indent() {
    let mixed_runs = vec![
        TextRun {
            text: "В зимний период".into(),
            bold: true,
            font_size: 12.0,
            font_name: "Times New Roman".into(),
            ..Default::default()
        },
        TextRun {
            text: " отмечается повторяемость явлений".into(),
            bold: false,
            font_size: 12.0,
            font_name: "Times New Roman".into(),
            ..Default::default()
        },
    ];
    let lines = vec![
        line("Первый абзац начинается", 71.0, 100.0, 369.0, 12.0, false),
        line("и продолжается", 50.0, 120.0, 369.0, 12.0, false),
        line("до конца.", 50.0, 140.0, 180.0, 12.0, false),
        styled_line(
            "В зимний период отмечается повторяемость явлений",
            71.0,
            170.0,
            369.0,
            12.0,
            true,
            mixed_runs,
        ),
        line("второй строкой абзаца", 50.0, 190.0, 369.0, 12.0, false),
        line("и третьей строкой.", 50.0, 210.0, 220.0, 12.0, false),
    ];
    let blocks = classify_lines(&lines, 419.0, 595.0);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].kind, BlockKind::Paragraph);
    assert_eq!(blocks[0].align, "justify");
    assert_eq!(blocks[0].first_line_indent, 21.0);
    assert!(!blocks[0].bold);
    assert_eq!(blocks[1].kind, BlockKind::Paragraph);
    assert!(
        !blocks[1].bold,
        "mixed inline bold must not make the block bold"
    );
    assert_eq!(blocks[1].align, "justify");
    assert!(blocks[1].runs.iter().any(|run| run.bold));
}

#[test]
fn tight_line_boxes_with_normal_leading_stay_one_paragraph() {
    // PDFium ink boxes are tight: a line with a descender is 9pt tall at 12pt
    // type while the next line's ascenders start 20.5pt below. The 11.5pt
    // bbox gap is normal leading, not a new paragraph.
    let tight = |text: &str, x0: f64, top: f64, x1: f64| {
        let mut value = line(text, x0, top, x1, 12.0, false);
        value.bbox[3] = top + 9.0;
        value
    };
    let lines = vec![
        tight("Первый абзац начинается", 71.0, 100.0, 369.0),
        tight("и продолжается до конца.", 50.0, 120.5, 369.0),
        tight("Последняя строка абзаца.", 50.0, 141.0, 230.0),
        tight("Второй абзац начинается", 71.0, 161.5, 369.0),
    ];
    let blocks = classify_lines(&lines, 419.5, 595.0);
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert_eq!(blocks[0].lines.len(), 3);
    assert_eq!(blocks[1].lines.len(), 1);
}

#[test]
fn toc_page_number_segments_merge_into_their_leader_lines() {
    let lines = vec![
        line("ОГЛАВЛЕНИЕ", 50.0, 50.0, 136.0, 12.0, true),
        line("ВВЕДЕНИЕ……………………", 61.0, 70.0, 335.0, 12.0, false),
        line("5", 358.0, 70.2, 363.0, 12.0, false),
        line("Глава 1 РАЗДЕЛ……………………", 61.0, 84.0, 335.0, 12.0, false),
        line("9", 358.0, 84.2, 363.0, 12.0, false),
        line("Глава", 61.0, 98.0, 100.0, 12.0, false),
        line("2", 160.0, 98.2, 165.0, 12.0, false),
        line("РАЗДЕЛ……………………", 240.0, 98.4, 335.0, 12.0, false),
        line("15", 353.0, 98.2, 363.0, 12.0, false),
    ];
    let blocks = classify_lines(&lines, 419.5, 595.0);
    assert_eq!(blocks.len(), 4, "{blocks:?}");
    assert_eq!(blocks[1].lines.len(), 1);
    assert_eq!(blocks[1].lines[0].text, "ВВЕДЕНИЕ…………………… 5");
    assert_eq!(blocks[2].lines[0].text, "Глава 1 РАЗДЕЛ…………………… 9");
    assert_eq!(blocks[3].lines[0].text, "Глава 2 РАЗДЕЛ…………………… 15");
}

#[test]
fn toc_dot_leader_entries_stay_left_aligned_and_group_wrapped_titles() {
    let lines = vec![
        line("ОГЛАВЛЕНИЕ", 50.0, 50.0, 136.0, 12.0, true),
        line(
            "ВВЕДЕНИЕ…………………………………………...... 5",
            61.0,
            70.0,
            363.0,
            12.0,
            false,
        ),
        line(
            "Глава 1 АРКТИКА — ОСОБЫЙ РЕГИОН",
            61.0,
            84.0,
            335.0,
            12.0,
            false,
        ),
        line(
            "РОССИЙСКОЙ ФЕДЕРАЦИИ ………………………. 9",
            61.0,
            98.0,
            363.0,
            12.0,
            false,
        ),
        line(
            "1.1 Раздел ………………………………… 15",
            78.0,
            112.0,
            363.0,
            12.0,
            false,
        ),
    ];
    let blocks = classify_lines(&lines, 419.5, 595.0);
    assert_eq!(blocks.len(), 4);
    assert_eq!((blocks[0].kind, blocks[0].level), (BlockKind::Heading, 1));
    assert!(blocks[1..]
        .iter()
        .all(|block| block.kind == BlockKind::Paragraph
            && block.align == "left"
            && block.level == 0
            && block.marker.is_empty()));
    assert_eq!(blocks[2].lines.len(), 2);
    assert!(blocks[2].text.contains("Глава 1") && blocks[2].text.contains('9'));
    assert!(blocks[3].lines[0].text.starts_with("1.1 Раздел"));
}

#[test]
fn toc_spaced_leaders_enable_toc_mode_but_only_consecutive_leaders_end_entries() {
    let lines = vec![
        line("First . . . . 1", 50.0, 70.0, 300.0, 12.0, false),
        line("Wrapped title keeps going", 50.0, 84.0, 300.0, 12.0, false),
        line("Second .... 2", 50.0, 98.0, 300.0, 12.0, false),
        line("Third .... 3", 50.0, 112.0, 300.0, 12.0, false),
    ];
    let blocks = classify_lines(&lines, 419.5, 595.0);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].lines.len(), 3);
    assert_eq!(blocks[1].lines.len(), 1);
    assert!(blocks
        .iter()
        .all(|block| block.kind == BlockKind::Paragraph && block.align == "left"));
}

#[test]
fn numbered_continuation_with_missing_dot_becomes_next_bullet() {
    let lines = vec![
        line("1. First item.", 50.0, 100.0, 300.0, 10.0, false),
        line("2 Second item", 60.0, 130.0, 300.0, 10.0, false),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].kind, BlockKind::Bullet);
    assert_eq!(blocks[0].marker, "1.");
    assert_eq!(blocks[0].text, "First item.");
    assert_eq!(blocks[1].kind, BlockKind::Bullet);
    assert_eq!(blocks[1].marker, "2.");
    assert_eq!(blocks[1].text, "Second item");
}

#[test]
fn bullet_runs_strip_marker_and_match_text() {
    let cases = [
        ("• Replace the form", "•", "Replace the form"),
        ("- dash item", "•", "dash item"),
        ("1. First item", "1.", "First item"),
        ("а) letter item", "а)", "letter item"),
    ];
    for (raw, marker, item) in cases {
        let blocks = classify_lines(&[line(raw, 50.0, 100.0, 300.0, 10.0, false)], 595.0, 842.0);
        assert_eq!(blocks.len(), 1, "raw={raw}");
        assert_eq!(blocks[0].kind, BlockKind::Bullet, "raw={raw}");
        assert_eq!(blocks[0].marker, marker, "raw={raw}");
        assert_eq!(blocks[0].text, item, "raw={raw}");
        assert_eq!(runs_text(&blocks[0]), blocks[0].text, "raw={raw}");
    }

    let blocks = classify_lines(
        &[
            line("1. First item.", 50.0, 100.0, 300.0, 10.0, false),
            line("2 Second item", 60.0, 130.0, 300.0, 10.0, false),
        ],
        595.0,
        842.0,
    );
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        (blocks[0].marker.as_str(), blocks[0].text.as_str()),
        ("1.", "First item.")
    );
    assert_eq!(
        (blocks[1].marker.as_str(), blocks[1].text.as_str()),
        ("2.", "Second item")
    );
    assert!(blocks.iter().all(|block| runs_text(block) == block.text));

    // A marker in its own styled run is removed without disturbing item style.
    let marker_run = TextRun {
        text: "• ".into(),
        font_name: "Arial".into(),
        font_size: 10.0,
        bold: true,
        color: "#000000".into(),
        ..Default::default()
    };
    let item_run = TextRun {
        text: "Styled item".into(),
        font_name: "Arial".into(),
        font_size: 10.0,
        color: "#000000".into(),
        ..Default::default()
    };
    let styled = styled_line(
        "• Styled item",
        50.0,
        100.0,
        300.0,
        10.0,
        false,
        vec![marker_run, item_run],
    );
    let blocks = classify_lines(&[styled], 595.0, 842.0);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].kind, BlockKind::Bullet);
    assert_eq!(blocks[0].text, "Styled item");
    assert_eq!(runs_text(&blocks[0]), "Styled item");
    assert_eq!(blocks[0].runs.len(), 1);
    assert!(!blocks[0].runs[0].bold);

    // Wrapped bullet text keeps the space between lines after stripping.
    let blocks = classify_lines(
        &[
            line("• First line", 50.0, 100.0, 300.0, 10.0, false),
            line("continues here", 50.0, 113.0, 300.0, 10.0, false),
        ],
        595.0,
        842.0,
    );
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].kind, BlockKind::Bullet);
    assert_eq!(blocks[0].text, "First line continues here");
    assert_eq!(runs_text(&blocks[0]), blocks[0].text);
}

#[test]
fn hyphen_continuation_dehyphenates_in_text_and_runs() {
    let lines = vec![
        line("A hyphen-", 50.0, 100.0, 300.0, 10.0, false),
        line("ated word.", 50.0, 113.0, 300.0, 10.0, false),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "A hyphenated word.");
    assert_eq!(blocks[0].runs.len(), 1);
    assert_eq!(blocks[0].runs[0].text, "A hyphenated word.");
}

#[test]
fn cyrillic_hyphenated_compound_keeps_hyphen_at_line_break() {
    let lines = vec![
        line("транспортно-", 50.0, 100.0, 300.0, 10.0, false),
        line("логистических связей", 50.0, 113.0, 300.0, 10.0, false),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "транспортно-логистических связей");
    assert_eq!(blocks[0].runs[0].text, "транспортно-логистических связей");
}

#[test]
fn parallel_columns_do_not_merge_as_indented_paragraphs() {
    // Row-major input (left, right, left, right): the right-column line is
    // far beyond any first-line indent and must not absorb the left margin
    // continuation of the next row.
    let lines = vec![
        line(
            "Left first line of the column.",
            50.0,
            100.0,
            280.0,
            10.0,
            false,
        ),
        line(
            "Right first line of the column.",
            320.0,
            100.0,
            550.0,
            10.0,
            false,
        ),
        line(
            "Left second line of the column.",
            50.0,
            113.0,
            280.0,
            10.0,
            false,
        ),
        line(
            "Right second line of the column.",
            320.0,
            113.0,
            550.0,
            10.0,
            false,
        ),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        blocks[0].text,
        "Left first line of the column. Left second line of the column."
    );
    assert_eq!(
        blocks[1].text,
        "Right first line of the column. Right second line of the column."
    );
    assert_eq!(blocks[0].lines.len(), 2);
    assert_eq!(blocks[1].lines.len(), 2);
}

#[test]
fn centered_and_right_lines_get_alignment_hints() {
    let blocks = classify_lines(
        &[
            line("Centered Heading", 247.5, 50.0, 347.5, 10.0, false),
            line("Right aligned note", 480.0, 100.0, 580.0, 10.0, false),
        ],
        595.0,
        842.0,
    );
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].align, "center");
    assert_eq!(blocks[1].align, "right");
}

#[test]
fn block_fields_take_medians_dominants_and_glued_runs() {
    let lines = vec![
        line(
            "First line of the paragraph",
            50.0,
            100.0,
            300.0,
            10.0,
            false,
        ),
        line(
            "second line of the paragraph",
            50.0,
            113.0,
            300.0,
            10.0,
            false,
        ),
    ];
    let blocks = classify_lines(&lines, 595.0, 842.0);
    assert_eq!(blocks.len(), 1);
    let block = &blocks[0];
    assert_eq!(
        block.text,
        "First line of the paragraph second line of the paragraph"
    );
    assert_eq!(
        block.runs.len(),
        1,
        "identical styles across lines merge into one run"
    );
    assert_eq!(block.runs[0].text, block.text);
    assert_eq!(block.lines.len(), 2);
    assert_eq!(block.bbox, [50.0, 100.0, 300.0, 123.0]);
    assert_eq!(block.font_size, 10.0);
    assert_eq!(block.font_name, "Arial");
    assert_eq!(block.color, "#000000");
    assert!(!block.bold);
    assert!(!block.italic);
    assert_eq!(block.level, 0);
    assert!(!block.ocr_line);
}

#[test]
fn italic_and_color_follow_character_weight() {
    let mut italic = line("ABCDEF", 50.0, 100.0, 150.0, 10.0, false);
    italic.italic = true;
    italic.color = "#FF0000".into();
    italic.runs[0].italic = true;
    italic.runs[0].color = "#FF0000".into();
    let mut regular = line("XY", 50.0, 113.0, 150.0, 10.0, false);
    regular.color = "#0000FF".into();
    regular.runs[0].color = "#0000FF".into();
    let blocks = classify_lines(&[italic, regular], 595.0, 842.0);
    assert_eq!(blocks.len(), 1);
    assert!(blocks[0].italic);
    assert_eq!(blocks[0].color, "#FF0000");
}

#[test]
fn separate_furniture_matches_page_number_variants() {
    let page = |header: &str, number: &str| {
        vec![
            line(header, 50.0, 20.0, 220.0, 8.0, false),
            line("Body paragraph.", 50.0, 300.0, 500.0, 10.0, false),
            line(number, 280.0, 810.0, 340.0, 9.0, false),
        ]
    };
    let pages = vec![
        page("Running header 1", "page 2"),
        page("Running header 2", "2 / 10"),
        page("Running header 3", "стр. 3"),
        page("Running header 4", "2 of 10"),
    ];
    let (cleaned, furniture) = separate_furniture(pages, &[842.0; 4]);
    assert!(cleaned.iter().all(|p| p.len() == 1));
    assert_eq!(cleaned[0][0].text, "Body paragraph.");
    assert!(furniture.iter().all(|p| p.len() == 2));
    assert_eq!(furniture[0][0].text, "Running header 1");
    assert_eq!(furniture[1][1].text, "2 / 10");
    assert_eq!(furniture[2][1].text, "стр. 3");
    assert_eq!(furniture[3][1].text, "2 of 10");
    assert!(furniture
        .iter()
        .flatten()
        .all(|b| b.kind == BlockKind::Footer && b.align == "left" && b.level == 0));
}

#[test]
fn unique_edge_lines_four_digit_numbers_and_midpage_numbers_are_kept() {
    let pages = vec![vec![
        line("Unique header", 50.0, 20.0, 200.0, 8.0, false),
        line("2020", 290.0, 810.0, 320.0, 9.0, false),
        line("2", 290.0, 300.0, 300.0, 9.0, false),
        line("Body.", 50.0, 400.0, 200.0, 10.0, false),
    ]];
    let (cleaned, furniture) = separate_furniture(pages, &[842.0]);
    assert_eq!(cleaned[0].len(), 4);
    assert!(furniture[0].is_empty());
}

#[test]
fn sample_pdf_lines_classify_into_logical_blocks() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/quarterly-review.pdf");
    let pdf = unidoc_pdf::PdfDoc::open(&path).unwrap();
    let (width, height) = pdf.page_size(0).unwrap();
    let lines = unidoc_layout::lines::lines_from_chars(&pdf.chars(0).unwrap());
    let blocks = classify_lines(&lines, width, height);
    assert!(!blocks.is_empty());
    assert!(blocks.iter().any(|block| block.kind == BlockKind::Heading
        && block.text.contains("Quarterly Operations Review")
        && block.level == 1));
    assert!(blocks.iter().all(|block| !block.ocr_line));
}

#[test]
fn empty_inputs_and_short_page_heights_do_not_panic() {
    assert!(classify_lines(&[], 595.0, 842.0).is_empty());
    let (cleaned, furniture) = separate_furniture(vec![], &[]);
    assert!(cleaned.is_empty());
    assert!(furniture.is_empty());
    let (cleaned, furniture) = separate_furniture(
        vec![vec![line("Body.", 50.0, 300.0, 200.0, 10.0, false)]],
        &[],
    );
    assert_eq!(cleaned[0].len(), 1);
    assert!(furniture[0].is_empty());
}
