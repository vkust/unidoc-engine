use unidoc_layout::lines::{clean_font_name, is_bold_font, is_italic_font, lines_from_chars};
use unidoc_pdf::PdfChar;

fn ch(text: &str, x: f64, top: f64, size: f64, font: &str) -> PdfChar {
    PdfChar {
        text: text.into(),
        bbox: [x, top, x + size * 0.5, top + size],
        font_name: font.into(),
        font_size: size,
        bold: false,
        italic: false,
        underline: false,
        color: "#000000".into(),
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
    let pdf = unidoc_pdf::PdfDoc::open(&path).unwrap();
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
