use unidoc_layout::lines::{
    clean_font_name, is_bold_font, is_italic_font, lines_from_chars, lines_from_chars_in_page,
};
use unidoc_pdf::PdfDoc;
use unidoc_types::PdfChar;

fn ch(text: &str, x: f64, top: f64, size: f64, font: &str) -> PdfChar {
    PdfChar {
        text: text.into(),
        bbox: [x, top, x + size * 0.5, top + size],
        baseline: 0.0,
        font_name: font.into(),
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
fn font_aliases_and_styles_follow_ingest_rules() {
    assert_eq!(clean_font_name("SegoeUI-Bold"), "Segoe UI");
    assert_eq!(clean_font_name("NimbusRomNo9L-Regu"), "Times New Roman");
    assert_eq!(clean_font_name("SFTT1000"), "Arial");
    assert_eq!(clean_font_name("NotoSans-Regular"), "Arial");
    assert_eq!(
        clean_font_name("ABCDEF+HelveticaNeue-Condensed"),
        "Arial Narrow"
    );
    assert!(is_bold_font("Helvetica-Bold") && is_bold_font("BdIt"));
    assert!(is_italic_font("Times-Italic") && is_italic_font("BdIt"));
    assert!(!is_bold_font("Helvetica"));
}

#[test]
fn groups_runs_by_style_and_splits_at_large_horizontal_gaps() {
    let mut chars = vec![
        ch("A", 10.0, 20.0, 10.0, "Helvetica"),
        ch("B", 15.0, 20.0, 10.0, "Helvetica-Bold"),
        ch("C", 20.0, 20.0, 10.0, "Helvetica-Bold"),
    ];
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "ABC");
    assert_eq!(lines[0].runs.len(), 2);
    assert_eq!(lines[0].runs[0].font_name, "Arial");
    assert!(lines[0].runs[1].bold);
    assert!(lines[0].bold); // "BC" is the dominant run
    chars.push(ch("X", 200.0, 20.0, 10.0, "Helvetica"));
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "ABC");
    assert_eq!(lines[1].text, "X");
}

#[test]
fn maps_zapf_dingbats_bullet_glyph() {
    let mut c = ch("l", 30.0, 100.0, 12.0, "ZapfDingbats");
    c.font_name = "ZapfDingbats".into();
    let line = &lines_from_chars(&[c])[0];
    assert_eq!(line.text, "●");
    assert_eq!(line.runs[0].font_name, "Arial");
    assert_eq!(line.runs[0].font_size, 12.0);
}

#[test]
fn sample_pdf_produces_bold_heading_line() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/quarterly-review.pdf");
    let pdf = PdfDoc::open(&path).unwrap();
    let lines = lines_from_chars(&pdf.chars(0).unwrap());
    let heading = lines
        .iter()
        .find(|l| l.text.contains("Quarterly Operations Review"))
        .unwrap();
    assert!(heading.bold);
    assert!((heading.font_size - 20.0).abs() < 0.6);
    assert_eq!(heading.font_name, "Arial");
    assert!(!heading.runs.is_empty());
}

#[test]
fn maps_legacy_bullet_placeholders() {
    let cid = ch("(cid:127)", 10.0, 20.0, 10.0, "Helvetica");
    assert_eq!(lines_from_chars(&[cid])[0].text, "•");
    let del = ch("\u{7f}", 10.0, 20.0, 10.0, "Helvetica");
    assert_eq!(lines_from_chars(&[del])[0].text, "•");
}

#[test]
fn ignores_generated_controls_and_whitespace_only_chars() {
    let mut space = ch(" ", 15.0, 30.0, 10.0, "Helvetica");
    space.bbox = [15.0, 29.99, 17.8, 30.0]; // real space glyph: thin box
    let mut cr = ch("\r", 17.8, 30.0, 1.0, "");
    cr.bbox = [17.8, 30.0, 17.8, 30.0];
    let mut lf = ch("\n", 17.8, 30.0, 1.0, "");
    lf.bbox = [17.8, 30.0, 17.8, 30.0];
    let mut empty = ch("", 17.8, 30.0, 1.0, "");
    empty.bbox = [17.8, 30.0, 17.8, 30.0];
    // The gap between "1" and "8" is larger than a space threshold, but a
    // real space glyph sits only between "A" and "1".
    let chars = vec![
        ch("A", 10.0, 20.0, 10.0, "Helvetica"),
        space,
        ch("1", 18.0, 20.0, 10.0, "Helvetica"),
        ch("8", 23.0, 20.0, 10.0, "Helvetica"),
        cr,
        lf,
        empty,
    ];
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "A 18");
    assert_eq!(
        lines[0].runs.len(),
        1,
        "whitespace/control chars must not create runs"
    );
}

#[test]
fn infers_spaces_from_gaps_when_row_has_no_space_markers() {
    let chars = vec![
        ch("A", 10.0, 20.0, 10.0, "Helvetica"),
        ch("B", 20.0, 20.0, 10.0, "Helvetica"), // gap 5pt > 0.35*10
    ];
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "A B");
}

#[test]
fn tight_glyph_boxes_do_not_insert_spaces_inside_decimal_tokens() {
    // PDFium tight_bounds() geometry for "1.7M" at 9pt: the "1" ink box ends
    // far before the "." ink box starts (~0.27em) without a space character.
    let mut one = ch("1", 358.477, 305.529, 9.0, "Helvetica");
    one.bbox = [358.477, 305.529, 360.853, 312.0];
    let mut dot = ch(".", 363.319, 311.100, 9.0, "Helvetica");
    dot.bbox = [363.319, 311.100, 364.219, 312.0];
    let mut seven = ch("7", 365.425, 305.637, 9.0, "Helvetica");
    seven.bbox = [365.425, 305.637, 369.601, 312.0];
    let mut m = ch("M", 370.672, 305.556, 9.0, "Helvetica");
    m.bbox = [370.672, 305.556, 376.819, 312.0];
    let lines = lines_from_chars(&[one, dot, seven, m]);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "1.7M");
}

#[test]
fn tight_leading_two_column_lines_stay_separate() {
    // Tight glyph boxes (PDFium FPDFText_GetCharBox) at 10pt type with 11.9pt
    // leading: the left column's descender touches the right column's
    // ascender, and the columns' baselines are offset by ~3pt. Lines must not
    // cascade into one row, and the column gutter (22.8pt) must split.
    let glyph = |text: &str, x0: f64, top: f64, bottom: f64| {
        let mut c = ch(text, x0, top, 10.0, "Helvetica");
        c.bbox = [x0, top, x0 + 4.0, bottom];
        c
    };
    let chars = vec![
        glyph("I", 50.0, 208.47, 215.06),
        glyph("n", 54.0, 210.48, 215.06),
        glyph("p", 58.0, 210.48, 217.21),
        glyph("R", 309.0, 217.35, 224.09),
        glyph("e", 313.0, 219.37, 224.21),
        glyph("i", 50.0, 220.21, 227.02),
        glyph("n", 54.0, 222.44, 227.02),
        glyph("[", 309.0, 229.44, 237.58),
        glyph("1", 313.0, 229.31, 236.04),
    ];
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 4, "{lines:?}");
    let mut texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    texts.sort_unstable();
    assert_eq!(texts, vec!["Inp", "Re", "[1", "in"]);
    for line in &lines {
        let width = line.bbox[2] - line.bbox[0];
        assert!(width < 100.0, "line spans both columns: {line:?}");
    }
}

#[test]
fn unmapped_flat_glyph_maps_to_hyphen() {
    for raw in ["\u{fffe}", "\u{2}"] {
        let mut hyphen = ch(raw, 283.5, 287.1, 10.0, "Helvetica");
        hyphen.bbox = [283.5, 287.1, 285.9, 287.73];
        let lines = lines_from_chars(&[hyphen]);
        assert_eq!(lines.len(), 1, "raw={raw:?}");
        assert_eq!(lines[0].text, "-", "raw={raw:?}");
    }
}

#[test]
fn synthetic_space_inside_wide_next_glyph_is_kept() {
    // PDFium synthetic space at 162.0 sits inside the tight box of "f"
    // (160.5-166.2) after a wide "g" (154.1-158.8); content order says it
    // belongs between "g" and "f".
    let mut g = ch("g", 154.1, 261.34, 10.0, "Helvetica");
    g.bbox = [154.1, 261.34, 158.8, 267.78];
    let mut space = ch(" ", 162.0, 265.73, 10.0, "Helvetica");
    space.bbox = [162.0, 265.73, 162.0, 265.73];
    let mut f = ch("f", 160.5, 258.98, 10.0, "Helvetica");
    f.bbox = [160.5, 258.98, 166.2, 267.79];
    let mut r = ch("r", 165.2, 261.34, 10.0, "Helvetica");
    r.bbox = [165.2, 261.34, 168.9, 265.73];
    let lines = lines_from_chars(&[g, space, f, r]);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "g fr");
}

#[test]
fn space_marker_inside_previous_glyph_follows_content_order() {
    // "наличия постоянного" in the arctic PDF (10pt text matrix scaled font):
    // PDFium places the synthetic space box at x=134.9, inside the "я" box
    // (134.4-139.7), while the content order is "я", space, "п".
    let mut i = ch("и", 128.2, 77.24, 10.0, "Helvetica");
    i.bbox = [128.2, 77.24, 134.1, 82.68];
    let mut ya = ch("я", 134.4, 77.24, 10.0, "Helvetica");
    ya.bbox = [134.4, 77.24, 139.7, 82.68];
    let mut space = ch(" ", 134.9, 82.68, 10.0, "Helvetica");
    space.bbox = [134.9, 82.68, 134.9, 82.68];
    let mut p = ch("п", 144.1, 77.24, 10.0, "Helvetica");
    p.bbox = [144.1, 77.24, 150.0, 82.68];
    let lines = lines_from_chars(&[i, ya, space, p]);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "ия п");
}

#[test]
fn rotated_chars_are_ignored_by_horizontal_lines() {
    let mut stamp = ch("2", 18.5, 239.8, 20.0, "Helvetica");
    stamp.bbox = [18.5, 239.8, 32.0, 248.5];
    stamp.rotated = true;
    let mut body = ch("D", 62.0, 247.3, 10.0, "Helvetica");
    body.bbox = [62.0, 247.3, 69.0, 253.8];
    let lines = lines_from_chars(&[stamp, body]);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "D");
}

#[test]
fn splits_columns_at_a_22pt_gutter() {
    // Two 48pt columns repeated over 8 rows with a 22.8pt empty gutter: the
    // gutter is detected from glyph-centre density and every row splits there.
    let mut chars = Vec::new();
    for row in 0..8 {
        let top = 100.0 + row as f64 * 20.0;
        for (letter, x) in [('A', 50.0), ('B', 120.8)] {
            for i in 0..48 {
                let x0 = x + i as f64;
                let mut glyph = ch(&letter.to_string(), x0, top, 10.0, "Helvetica");
                glyph.bbox = [x0, top, x0 + 1.0, top + 7.0];
                chars.push(glyph);
            }
        }
    }
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 16);
    let left: String = std::iter::repeat_n('A', 48).collect();
    let right: String = std::iter::repeat_n('B', 48).collect();
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    assert!(texts
        .chunks(2)
        .all(|pair| pair == [left.as_str(), right.as_str()]));
}

#[test]
fn splits_very_wide_form_field_gaps_on_a_gutterless_page() {
    // Four full-width rows keep column-gutter detection empty; on the fifth
    // row a form-style label/value gap is far wider than any justified word
    // space and must split into two segments without a space glyph between.
    let mut chars = Vec::new();
    for row in 0..4 {
        let top = 100.0 + row as f64 * 20.0;
        for i in 0..60 {
            chars.push(ch("a", 50.0 + i as f64 * 5.0, top, 10.0, "Helvetica"));
        }
    }
    chars.push(ch("A", 50.0, 200.0, 10.0, "Helvetica"));
    chars.push(ch("B", 125.0, 200.0, 10.0, "Helvetica"));
    let lines = lines_from_chars(&chars);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    assert!(
        texts.contains(&"A") && texts.contains(&"B"),
        "form gap must split: {texts:?}"
    );
}

#[test]
fn justified_word_gaps_are_not_column_gutters() {
    // Six full-width rows with 30pt word gaps (12pt type, as in the arctic
    // book) whose gap positions alternate between rows: no persistent empty
    // strip exists, so the rows must not be split.
    let mut chars = Vec::new();
    let add_word = |chars: &mut Vec<PdfChar>, start: f64, count: usize, top: f64| {
        for j in 0..count {
            let x0 = start + j as f64 * 5.0;
            let mut glyph = ch("a", x0, top, 12.0, "Helvetica");
            glyph.bbox = [x0, top, x0 + 4.0, top + 8.5];
            chars.push(glyph);
        }
    };
    for row in 0..6usize {
        let top = 100.0 + row as f64 * 24.0;
        if row % 2 == 0 {
            add_word(&mut chars, 50.0, 21, top); // ends 154
            add_word(&mut chars, 184.0, 31, top); // gap 30pt, ends 338
        } else {
            add_word(&mut chars, 50.0, 27, top); // ends 184
            add_word(&mut chars, 214.0, 24, top); // gap 30pt, ends 333
        }
    }
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 6, "{lines:?}");
    let expected = format!("{} {}", "a".repeat(21), "a".repeat(31));
    assert_eq!(lines[0].text, expected);
}

#[test]
fn bounded_line_building_drops_offpage_glyphs_and_caps_huge_extents() {
    use std::time::{Duration, Instant};

    // Unclamped PDFium coordinates far outside A4 must not enter rows or
    // grow the coverage profile.
    let mut chars = vec![
        ch("O", 50.0, 100.0, 10.0, "Helvetica"),
        ch("K", 55.0, 100.0, 10.0, "Helvetica"),
    ];
    let mut far = ch("X", 2_000_000.0, 100.0, 10.0, "Helvetica");
    far.bbox = [2_000_000.0, 100.0, 2_000_005.0, 110.0];
    chars.push(far);
    let mut insane = ch("Y", 1_000_000_000.0, 100.0, 10.0, "Helvetica");
    insane.bbox = [1_000_000_000.0, 100.0, 1_000_000_005.0, 110.0];
    chars.push(insane);
    let start = Instant::now();
    let lines = lines_from_chars_in_page(&chars, 595.28, 841.89);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "OK");
    assert!(start.elapsed() < Duration::from_secs(2));

    // A page with huge declared width and glyphs at opposite extremes uses a
    // scaled, capped coverage profile instead of one bin per point.
    let mut huge = Vec::new();
    for row in 0..8 {
        let top = 100.0 + row as f64 * 20.0;
        for (text, x) in [("A", 50.0), ("B", 10_000_000.0)] {
            let mut glyph = ch(text, x, top, 10.0, "Helvetica");
            glyph.bbox = [x, top, x + 5.0, top + 10.0];
            huge.push(glyph);
        }
    }
    let start = Instant::now();
    let huge_lines = lines_from_chars_in_page(&huge, 10_000_100.0, 1000.0);
    assert!(!huge_lines.is_empty());
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn fallback_splits_single_row_at_wide_gaps() {
    // A page too short for gutter detection still splits far-apart fields.
    let mut a = ch("A", 50.0, 50.0, 10.0, "Helvetica");
    a.bbox = [50.0, 50.0, 56.0, 57.0];
    let mut b = ch("B", 300.0, 50.0, 10.0, "Helvetica");
    b.bbox = [300.0, 50.0, 306.0, 57.0];
    let lines = lines_from_chars(&[a, b]);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "A");
    assert_eq!(lines[1].text, "B");
}

#[test]
fn merges_runs_by_style_and_takes_dominant_run_style() {
    let mut a = ch("A", 10.0, 20.0, 10.0, "Times-Italic");
    a.italic = true;
    a.color = "#FF0000".into();
    let mut b = ch("B", 15.0, 20.0, 10.0, "Helvetica");
    b.color = "#FF0000".into();
    let mut b2 = ch("B", 20.0, 20.0, 10.0, "Helvetica");
    b2.color = "#FF0000".into();
    let mut c = ch("C", 25.0, 20.0, 10.0, "Helvetica");
    c.color = "#FF0000".into();
    c.underline = true;
    let lines = lines_from_chars(&[a, b, b2, c]);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "ABBC");
    assert_eq!(lines[0].runs.len(), 3);
    assert!(lines[0].runs[0].italic);
    assert_eq!(lines[0].runs[0].font_name, "Times New Roman");
    assert_eq!(lines[0].runs[1].text, "BB");
    assert_eq!(lines[0].runs[1].font_name, "Arial");
    assert!(lines[0].runs[2].underline);
    // "BB" is the dominant run.
    assert_eq!(lines[0].font_name, "Arial");
    assert!(!lines[0].italic);
    assert!(!lines[0].bold);
    assert_eq!(lines[0].color, "#FF0000");
}

fn loose_ch(text: &str, x: f64, baseline: f64, size: f64, font: &str) -> PdfChar {
    PdfChar {
        text: text.into(),
        bbox: [x, baseline - size, x + size * 0.55, baseline + size * 0.27],
        baseline,
        font_name: font.into(),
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
fn origin_baselines_keep_overlapping_loose_boxes_and_sidebars_separate() {
    // Loose boxes are taller than the 13.2pt line pitch, so a bottom-based
    // band cascades and interleaves adjacent lines; the origin baseline keeps
    // each line (and a sidebar with a 6.7pt offset) separate.
    let mut chars = Vec::new();
    for (line, baseline, x, text) in [
        (0, 191.8, 56.7, "left one"),
        (1, 205.0, 56.7, "left two"),
        (2, 198.5, 368.2, "side one"),
        (3, 211.7, 368.2, "side two"),
    ] {
        let _ = line;
        for (index, letter) in text.chars().enumerate() {
            chars.push(loose_ch(
                &letter.to_string(),
                x + index as f64 * 6.0,
                baseline,
                11.0,
                "PTSerif",
            ));
        }
    }
    let lines = lines_from_chars(&chars);
    let mut texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    texts.sort_unstable();
    assert_eq!(texts, vec!["left one", "left two", "side one", "side two"]);
}

#[test]
fn large_display_row_does_not_swallow_small_text_row_inside_its_band() {
    // A 6pt line at baseline 31.3 fits vertically inside the 24pt "1040" row
    // band (baseline 43.9); the floating-row merge must not glue them.
    let mut chars = Vec::new();
    for (index, letter) in "Treasury".chars().enumerate() {
        chars.push(loose_ch(
            &letter.to_string(),
            100.0 + index as f64 * 3.2,
            31.3,
            6.0,
            "Helvetica",
        ));
    }
    for (index, letter) in "1040".chars().enumerate() {
        chars.push(loose_ch(
            &letter.to_string(),
            43.2 + index as f64 * 10.0,
            43.9,
            24.0,
            "Helvetica",
        ));
    }
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 2, "{lines:?}");
    let mut texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    texts.sort_unstable();
    assert_eq!(texts, vec!["1040", "Treasury"]);
}

#[test]
fn superscript_marker_joins_adjacent_base_line() {
    // The raised footnote marker at the end of FROM WIKIBOOKS is a smaller
    // origin-baseline row; it must merge back into its base line.
    let mut chars = Vec::new();
    for (index, letter) in "FROM".chars().enumerate() {
        chars.push(loose_ch(
            &letter.to_string(),
            56.7 + index as f64 * 7.0,
            156.6,
            11.0,
            "PTSerif",
        ));
    }
    chars.push(loose_ch("1", 83.75, 150.9, 8.2, "PTSerif"));
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].text, "FROM1");
    assert!(lines[0]
        .runs
        .iter()
        .any(|run| (run.font_size - 8.2).abs() < 0.01));
}

#[test]
fn sparse_two_column_gutter_uses_row_occupancy_fallback() {
    // Seven short body rows in two columns (gutter 20pt) plus two full-width
    // list rows crossing the gutter. Glyph-centre counts tie the gutter with
    // the sparse columns, so the row-occupancy fallback must find it and keep
    // L/R columns separate.
    let mut chars = Vec::new();
    for row in 0..7usize {
        let baseline = 100.0 + row as f64 * 15.0;
        for index in 0..20usize {
            chars.push(loose_ch(
                "L",
                50.0 + index as f64 * 5.0,
                baseline,
                10.0,
                "Helvetica",
            ));
            chars.push(loose_ch(
                "R",
                170.0 + index as f64 * 5.0,
                baseline,
                10.0,
                "Helvetica",
            ));
        }
    }
    for row in 0..2usize {
        let baseline = 300.0 + row as f64 * 15.0;
        for index in 0..45usize {
            chars.push(loose_ch(
                "X",
                50.0 + index as f64 * 5.0,
                baseline,
                10.0,
                "Helvetica",
            ));
        }
    }
    let lines = lines_from_chars(&chars);
    assert_eq!(lines.len(), 16, "{lines:?}");
    assert!(lines
        .iter()
        .all(|line| !(line.text.contains('L') && line.text.contains('R'))));
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.text == "L".repeat(20))
            .count(),
        7
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.text == "R".repeat(20))
            .count(),
        7
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.text == "X".repeat(45))
            .count(),
        2
    );
}
