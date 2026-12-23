//! Characters → visual lines and styled runs.
//!
//! Port of PdfToAll `ingest.py` font/line heuristics, adapted to `PdfChar`
//! (geometry and bold/italic already come from PDFium). PDFium also emits
//! synthetic spaces (collapsed boxes with an empty font name) and `\r`/`\n`
//! line breaks; whitespace characters are kept as spacing markers instead of
//! text runs, and real word gaps come from those markers (or from geometry
//! when a row has no marker at all).

use unidoc_model::{BBox, TextLine, TextRun};
use unidoc_pdf::PdfChar;

/// Split a visual row when the horizontal gap exceeds this many font sizes.
const SPLIT_FONT_FACTOR: f64 = 3.0;
/// Minimum horizontal split gap in PDF points.
const SPLIT_MIN_GAP: f64 = 24.0;

/// Map a raw PDF font name to a familiar Word font family.
///
/// Mirrors `ingest.py::_clean_font_name`: strips subset prefixes, folds common
/// PostScript names into the fonts Word actually has, and keeps the base family
/// for everything else.
pub fn clean_font_name(raw: &str) -> String {
    let raw = raw.split_once('+').map_or(raw, |(_, rest)| rest).trim();
    if raw.is_empty() {
        return String::new();
    }
    let low = raw.to_lowercase();
    let has = |tokens: &[&str]| tokens.iter().any(|token| low.contains(token));

    if has(&[
        "times",
        "nimbusrom",
        "liberationserif",
        "freeserif",
        "tinos",
        "newton",
    ]) {
        return "Times New Roman".to_string();
    }
    if has(&[
        "arial",
        "helvetica",
        "nimbussans",
        "liberationsans",
        "freesans",
        "arimo",
        "franklingothic",
        "sftt",
    ]) {
        if has(&["narrow", "condensed", "-cn", "blkcn"]) {
            return "Arial Narrow".to_string();
        }
        return "Arial".to_string();
    }
    if has(&["segoeui", "segoe ui"]) {
        return "Segoe UI".to_string();
    }
    if has(&["notosans", "noto sans", "opensans", "open sans"]) {
        return "Arial".to_string();
    }
    if has(&["notoserif", "noto serif"]) {
        return "Times New Roman".to_string();
    }
    if has(&["calibri"]) {
        return "Calibri".to_string();
    }
    if has(&["cambria"]) {
        return "Cambria".to_string();
    }
    if has(&["georgia"]) {
        return "Georgia".to_string();
    }
    if has(&["verdana"]) {
        return "Verdana".to_string();
    }
    if has(&["courier", "nimbusmono", "nimbusmonl", "liberationmono"]) {
        return "Courier New".to_string();
    }
    if ["cmsy", "cmmi", "cmr", "cmbx", "cmex", "cmsl", "cmtt"]
        .iter()
        .any(|prefix| low.starts_with(prefix))
    {
        return "Cambria Math".to_string();
    }
    let base = raw.split('-').next().unwrap_or("");
    if base.is_empty() {
        raw.to_string()
    } else {
        base.to_string()
    }
}

/// True when the raw font name denotes a bold face.
pub fn is_bold_font(name: &str) -> bool {
    let low = name.to_lowercase();
    [
        "bold", "black", "heavy", "semibold", "demi", "medi", "-bd", "bdit", "blk",
    ]
    .iter()
    .any(|token| low.contains(token))
}

/// True when the raw font name denotes an italic/oblique face.
pub fn is_italic_font(name: &str) -> bool {
    let low = name.to_lowercase();
    ["italic", "oblique", "ital", "-it", "bdit"]
        .iter()
        .any(|token| low.contains(token))
}

/// One normalized, non-whitespace character ready for grouping.
#[derive(Debug, Clone)]
struct Glyph {
    text: String,
    bbox: BBox,
    font_name: String,
    font_size: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    color: String,
}

/// Position of a whitespace character (real space glyph or PDFium synthetic
/// space with a collapsed box).
#[derive(Debug, Clone, Copy)]
struct SpaceMarker {
    bbox: BBox,
}

#[derive(Debug, Default)]
struct Row {
    glyphs: Vec<Glyph>,
    top: f64,
    bottom: f64,
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn is_symbol_font(raw_font: &str) -> bool {
    let low = raw_font.to_lowercase();
    low.contains("dingbat") || low.contains("symbol")
}

/// True for characters that must be dropped before layout. DEL (`\u{7f}`) is
/// the exception: it is a legacy bullet placeholder mapped to `•`.
fn is_ignored_control(text: &str) -> bool {
    text != "\u{7f}" && text.chars().any(char::is_control)
}

/// Classify whitespace/control characters before glyph normalization.
fn space_marker(ch: &PdfChar) -> Option<SpaceMarker> {
    if ch.text.is_empty() || is_ignored_control(&ch.text) {
        return None;
    }
    if !ch.text.chars().all(char::is_whitespace) {
        return None;
    }
    if ch.bbox.iter().any(|value| !value.is_finite()) {
        return None;
    }
    Some(SpaceMarker { bbox: ch.bbox })
}

/// Normalize glyph placeholders and ZapfDingbats/Symbol marker characters.
fn normalize_text(text: &str, raw_font: &str) -> Option<(String, bool)> {
    if text.is_empty() || is_ignored_control(text) || text.chars().all(char::is_whitespace) {
        return None;
    }
    let mut normalized = match text {
        "(cid:127)" | "\u{7f}" => "\u{2022}".to_string(),
        "\u{2217}" => "*".to_string(),
        other => other.to_string(),
    };
    let symbol = is_symbol_font(raw_font);
    if symbol {
        normalized = match normalized.as_str() {
            "l" => "\u{25cf}".to_string(),        // ●
            "n" => "\u{25a0}".to_string(),        // ■
            "u" => "\u{25c6}".to_string(),        // ◆
            "m" => "\u{25a1}".to_string(),        // □
            "q" => "\u{2756}".to_string(),        // ❖
            "\u{00a1}" => "\u{25cf}".to_string(), // ¡ → ●
            "\u{00d8}" => "\u{25c6}".to_string(), // Ø → ◆
            _ => normalized,
        };
    }
    Some((normalized, symbol))
}

fn glyph_from_char(ch: &PdfChar) -> Option<Glyph> {
    let [x0, top, x1, bottom] = ch.bbox;
    if ![x0, top, x1, bottom].iter().all(|v| v.is_finite()) {
        return None;
    }
    // Collapsed boxes of control characters or empty glyphs carry no text.
    if x1 <= x0 || bottom <= top {
        return None;
    }
    let (text, symbol) = normalize_text(&ch.text, &ch.font_name)?;

    let size = if ch.font_size.is_finite() && ch.font_size > 0.0 {
        round1(ch.font_size)
    } else {
        round1(bottom - top)
    };
    if size <= 0.0 {
        return None;
    }

    let font_name = if symbol {
        "Arial".to_string()
    } else {
        clean_font_name(&ch.font_name)
    };
    Some(Glyph {
        text,
        bbox: ch.bbox,
        font_name,
        font_size: size,
        bold: ch.bold || is_bold_font(&ch.font_name),
        italic: ch.italic || is_italic_font(&ch.font_name),
        underline: ch.underline,
        color: ch.color.clone(),
    })
}

fn same_style(a: &TextRun, b: &TextRun) -> bool {
    a.font_name == b.font_name
        && a.font_size == b.font_size
        && a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.color == b.color
}

/// True when `marker` sits between the two glyphs and is vertically inside
/// the row. Real spaces span the gap; PDFium synthetic spaces are collapsed
/// points at the baseline, so the horizontal tolerance absorbs sidebearings.
fn marker_in_gap(marker: &SpaceMarker, prev: &Glyph, next: &Glyph) -> bool {
    let tol = (0.1 * prev.font_size.max(next.font_size)).max(0.5);
    marker.bbox[0] >= prev.bbox[2] - tol && marker.bbox[2] <= next.bbox[0] + tol
}

fn marker_in_row(marker: &SpaceMarker, top: f64, bottom: f64) -> bool {
    let margin = 1.5;
    marker.bbox[1] <= bottom + margin && marker.bbox[3] >= top - margin
}

fn gap_implies_space(prev: &Glyph, next: &Glyph) -> bool {
    let gap = next.bbox[0] - prev.bbox[2];
    // `PdfChar` boxes are PDFium tight ink bounds (pdfminer uses advance
    // widths), so narrow glyphs such as "1" and "." leave gaps of ~0.27em even
    // inside a single token ("1.7M"). A real word gap with tight boxes is
    // wider (~0.35em+), while the fallback still catches the 0.5em synthetic
    // gap used by the line tests.
    let threshold = (0.8_f64).max(0.35 * prev.font_size.max(next.font_size));
    gap > threshold
}

fn push_glyph(
    runs: &mut Vec<TextRun>,
    glyph: &Glyph,
    prev: Option<&Glyph>,
    row_spaces: &[&SpaceMarker],
) {
    if let Some(prev) = prev {
        // When PDFium reports spaces on this row (real glyphs or synthetic
        // markers), trust them: tight digit/punctuation boxes can leave gaps
        // larger than a space without an actual space character.
        let separated = if row_spaces.is_empty() {
            gap_implies_space(prev, glyph)
        } else {
            row_spaces
                .iter()
                .any(|marker| marker_in_gap(marker, prev, glyph))
        };
        if separated {
            if let Some(last) = runs.last_mut() {
                if !last.text.ends_with(char::is_whitespace) {
                    last.text.push(' ');
                }
            }
        }
    }
    let style = TextRun {
        text: glyph.text.clone(),
        font_name: glyph.font_name.clone(),
        font_size: glyph.font_size,
        bold: glyph.bold,
        italic: glyph.italic,
        underline: glyph.underline,
        color: glyph.color.clone(),
    };
    match runs.last_mut() {
        Some(last) if same_style(last, &style) => last.text.push_str(&style.text),
        _ => runs.push(style),
    }
}

/// Strip boundary whitespace from runs and return the joined line text.
fn trim_runs(runs: &mut Vec<TextRun>) -> String {
    let mut start = 0;
    while start < runs.len() {
        let trimmed = runs[start].text.trim_start().to_string();
        if trimmed.is_empty() {
            start += 1;
        } else {
            runs[start].text = trimmed;
            break;
        }
    }
    if start > 0 {
        runs.drain(..start);
    }
    let mut end = runs.len();
    while end > 0 {
        let trimmed = runs[end - 1].text.trim_end().to_string();
        if trimmed.is_empty() {
            end -= 1;
        } else {
            runs[end - 1].text = trimmed;
            break;
        }
    }
    runs.truncate(end);
    runs.retain(|run| !run.text.is_empty());
    runs.iter().map(|run| run.text.as_str()).collect()
}

fn line_from_segment(segment: &[&Glyph], row_spaces: &[&SpaceMarker]) -> Option<TextLine> {
    let mut runs: Vec<TextRun> = Vec::new();
    let mut prev: Option<&Glyph> = None;
    for glyph in segment {
        push_glyph(&mut runs, glyph, prev, row_spaces);
        prev = Some(glyph);
    }
    let text = trim_runs(&mut runs);
    if text.is_empty() || runs.is_empty() {
        return None;
    }

    let mut bbox = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for glyph in segment {
        bbox[0] = bbox[0].min(glyph.bbox[0]);
        bbox[1] = bbox[1].min(glyph.bbox[1]);
        bbox[2] = bbox[2].max(glyph.bbox[2]);
        bbox[3] = bbox[3].max(glyph.bbox[3]);
    }

    // Dominant run = the run carrying the most characters (ties: first run).
    let mut dominant = 0;
    let mut dominant_len = 0;
    for (index, run) in runs.iter().enumerate() {
        let len = run.text.chars().count();
        if len > dominant_len {
            dominant_len = len;
            dominant = index;
        }
    }
    let style = &runs[dominant];

    Some(TextLine {
        text,
        bbox,
        font_size: style.font_size,
        font_name: style.font_name.clone(),
        bold: style.bold,
        italic: style.italic,
        color: style.color.clone(),
        runs,
    })
}

/// Group PDF characters into visual lines with styled runs.
///
/// Whitespace-only, control and collapsed characters are never rendered as
/// glyphs. Rows are grouped by vertical overlap of tight glyph boxes and split
/// into separate lines at wide horizontal gaps (columns, fields). Runs merge
/// adjacent glyphs with the same cleaned font, rounded size,
/// bold/italic/underline and colour; word spaces come from PDFium's space
/// characters (real or synthetic), falling back to inter-glyph gaps only on
/// rows that have no space markers at all.
pub fn lines_from_chars(chars: &[PdfChar]) -> Vec<TextLine> {
    let mut glyphs: Vec<Glyph> = Vec::new();
    let mut spaces: Vec<SpaceMarker> = Vec::new();
    for ch in chars {
        if let Some(marker) = space_marker(ch) {
            spaces.push(marker);
            continue;
        }
        if is_ignored_control(&ch.text) {
            continue;
        }
        if let Some(glyph) = glyph_from_char(ch) {
            glyphs.push(glyph);
        }
    }

    glyphs.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });

    // Tight PDFium boxes give punctuation and descenders quite different tops,
    // so rows are built from vertical overlap of the whole row range, not from
    // equal tops.
    let mut rows: Vec<Row> = Vec::new();
    for glyph in glyphs {
        let mut best: Option<(usize, f64)> = None;
        for (index, row) in rows.iter().enumerate() {
            let overlap = row.bottom.min(glyph.bbox[3]) - row.top.max(glyph.bbox[1]);
            if overlap > 0.0 && best.is_none_or(|(_, best_overlap)| overlap > best_overlap) {
                best = Some((index, overlap));
            }
        }
        match best {
            Some((index, _)) => {
                let row = &mut rows[index];
                row.top = row.top.min(glyph.bbox[1]);
                row.bottom = row.bottom.max(glyph.bbox[3]);
                row.glyphs.push(glyph);
            }
            None => rows.push(Row {
                top: glyph.bbox[1],
                bottom: glyph.bbox[3],
                glyphs: vec![glyph],
            }),
        }
    }

    let mut lines = Vec::new();
    for mut row in rows {
        let row_spaces: Vec<&SpaceMarker> = spaces
            .iter()
            .filter(|marker| marker_in_row(marker, row.top, row.bottom))
            .collect();
        row.glyphs.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        let mut segments: Vec<Vec<&Glyph>> = Vec::new();
        for glyph in &row.glyphs {
            if let Some(segment) = segments.last_mut() {
                let prev = *segment.last().expect("segment is never empty");
                let gap = glyph.bbox[0] - prev.bbox[2];
                let split_gap =
                    SPLIT_MIN_GAP.max(SPLIT_FONT_FACTOR * prev.font_size.max(glyph.font_size));
                if gap > split_gap {
                    segments.push(vec![glyph]);
                    continue;
                }
            }
            match segments.last_mut() {
                Some(segment) => segment.push(glyph),
                None => segments.push(vec![glyph]),
            }
        }
        for segment in segments {
            if let Some(line) = line_from_segment(&segment, &row_spaces) {
                lines.push(line);
            }
        }
    }
    lines
}
