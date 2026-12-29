//! Characters → visual lines and styled runs.
//!
//! Port of PdfToAll `ingest.py` font/line heuristics, adapted to `PdfChar`
//! (geometry and bold/italic already come from PDFium). PDFium also emits
//! synthetic spaces (collapsed boxes with an empty font name) and `\r`/`\n`
//! line breaks; whitespace characters are kept as spacing markers instead of
//! text runs, and real word gaps come from those markers (or from geometry
//! when a row has no marker at all).

use std::collections::HashSet;

use unidoc_model::{BBox, TextLine, TextRun};
use unidoc_types::PdfChar;

/// Fallback split threshold (when a page has no detected column gutter):
/// split rows at gaps wider than this many font sizes / points (the original
/// heuristic for far-apart header fields).
const SPLIT_FONT_FACTOR: f64 = 3.0;
const SPLIT_MIN_GAP: f64 = 24.0;
/// Gaps wider than this many font sizes are form-field / column breaks even
/// on dense single-column pages where justified word spaces (about 2-4em at
/// most) suppress the ordinary wide-gap fallback.
const WIDE_SPLIT_FONT_FACTOR: f64 = 6.0;
/// Minimum width (PDF points) of a vertical strip that is empty in most text
/// rows to count as a column gutter. Bins in a gutter are crossed only by
/// full-width elements (titles, abstracts, figures).
pub(crate) const MIN_GUTTER_WIDTH: f64 = 10.0;
/// Upper bound on coverage-profile bins: page geometry from user PDFs must
/// never drive an unbounded allocation (for example a glyph at x = 1e9).
pub(crate) const MAX_COVERAGE_BINS: usize = 4096;
/// Tolerance (fraction of the page's long side, clamped) for keeping glyphs
/// whose centre is just outside the page box.
const PAGE_GLYPH_MARGIN_RATIO: f64 = 0.02;
const PAGE_GLYPH_MARGIN_MIN: f64 = 4.0;
const PAGE_GLYPH_MARGIN_MAX: f64 = 36.0;
/// A run of low-coverage bins is a gutter when its densest bin is at most this
/// share of the lower average coverage on the 40pt strips beside it. Comparing
/// with the sides (instead of a page-wide median) keeps a sparse column — for
/// example a page where one column holds only a figure caption — from looking
/// like one broad gutter.
const GUTTER_SIDE_RATIO: f64 = 0.55;
/// Width (in 1pt bins) of the strips beside a candidate gutter.
const GUTTER_SIDE_WINDOW: usize = 40;
/// Maximum distance between a glyph's bottom and a row's mean baseline,
/// relative to the smaller font size, for same-size glyphs to join the row.
/// Tight glyph boxes of one line vary by up to ~0.3 em (descenders below the
/// baseline), while consecutive lines are ~1.2 em apart; grouping by "any
/// vertical overlap" cascaded across tightly spaced lines and merged columns.
const ROW_BASELINE_TOLERANCE: f64 = 0.4;
/// Tolerance for script-size glyphs (super/subscripts) relative to the smaller
/// font size, so they stay attached to their line despite the baseline shift.
/// Scaling by the smaller size keeps tiny figure labels (font size 1) from
/// joining a large-font row.
const ROW_SCRIPT_TOLERANCE: f64 = 0.75;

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
    baseline: f64,
    /// Index of the source character in the PDFium text-page order. Spaces
    /// are attached to the glyphs around them in this order because PDFium's
    /// synthetic space boxes can be misplaced (for example inside the
    /// preceding glyph when the PDF scales the text matrix).
    order: usize,
}

#[derive(Debug, Default)]
struct Row {
    glyphs: Vec<Glyph>,
    top: f64,
    bottom: f64,
    /// Mean glyph bottom (baseline estimate) used to assign glyphs.
    baseline: f64,
    baseline_sum: f64,
    /// Largest font size seen in the row (reference for the tolerance).
    font_size: f64,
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

/// True for whitespace characters (real spaces or PDFium synthetic space
/// markers) before glyph normalization.
fn is_space_char(ch: &PdfChar) -> bool {
    if ch.text.is_empty() || is_ignored_control(&ch.text) {
        return false;
    }
    ch.text.chars().all(char::is_whitespace)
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

fn glyph_from_char(ch: &PdfChar, order: usize) -> Option<Glyph> {
    let [x0, top, x1, bottom] = ch.bbox;
    if ![x0, top, x1, bottom].iter().all(|v| v.is_finite()) {
        return None;
    }
    // Collapsed boxes of control characters or empty glyphs carry no text.
    if x1 <= x0 || bottom <= top {
        return None;
    }
    let width = x1 - x0;
    let height = bottom - top;
    let size_guess = if ch.font_size.is_finite() && ch.font_size > 0.0 {
        ch.font_size
    } else {
        height
    };
    // PDFium reports unmapped glyphs (for example the hyphen in a line-break
    // hyphenation) as control characters or U+FFFE/U+FFFD. With tight ink
    // bounds it is a wide flat box; primary extraction now uses loose glyph
    // boxes (full ascent..descent height), where the same hyphen is a
    // narrow, full-height box. Map both shapes to a hyphen so paragraph
    // joining can drop the break without a space.
    let hyphen_like = width > height * 1.5 && height <= size_guess * 0.35
        || height >= size_guess * 0.8 && width >= size_guess * 0.12 && width <= size_guess * 0.8;
    let unmapped = is_ignored_control(&ch.text) || ch.text == "\u{fffe}" || ch.text == "\u{fffd}";
    let (text, symbol) = if hyphen_like && unmapped {
        ("-".to_string(), false)
    } else {
        normalize_text(&ch.text, &ch.font_name)?
    };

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
        baseline: if ch.baseline.is_finite() && ch.baseline > 0.0 {
            ch.baseline
        } else {
            0.0
        },
        order,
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

/// True when PDFium emitted a space character between these two glyphs in
/// text-page order. Synthetic space boxes can be misplaced geometrically (for
/// example inside the preceding glyph when the PDF scales the text matrix),
/// so the content order of characters is authoritative for spaces.
fn gap_has_space_marker(prev: &Glyph, next: &Glyph, space_pairs: &HashSet<(usize, usize)>) -> bool {
    let key = (prev.order.min(next.order), prev.order.max(next.order));
    space_pairs.contains(&key)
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
    space_pairs: &HashSet<(usize, usize)>,
    use_markers: bool,
) {
    if let Some(prev) = prev {
        // When PDFium reports spaces on this row (real glyphs or synthetic
        // markers), trust their content order: tight digit/punctuation boxes
        // can leave gaps larger than a space without a space character.
        let separated = if use_markers {
            gap_has_space_marker(prev, glyph, space_pairs)
        } else {
            gap_implies_space(prev, glyph)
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

fn line_from_segment(
    segment: &[&Glyph],
    space_pairs: &HashSet<(usize, usize)>,
    use_markers: bool,
) -> Option<TextLine> {
    let mut runs: Vec<TextRun> = Vec::new();
    let mut prev: Option<&Glyph> = None;
    for glyph in segment {
        push_glyph(&mut runs, glyph, prev, space_pairs, use_markers);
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
    let mut baseline_sum = 0.0;
    let mut baseline_count = 0usize;
    for glyph in segment {
        bbox[0] = bbox[0].min(glyph.bbox[0]);
        bbox[1] = bbox[1].min(glyph.bbox[1]);
        bbox[2] = bbox[2].max(glyph.bbox[2]);
        bbox[3] = bbox[3].max(glyph.bbox[3]);
        if glyph.baseline > 0.0 {
            baseline_sum += glyph.baseline;
            baseline_count += 1;
        }
    }
    let baseline = if baseline_count > 0 {
        baseline_sum / baseline_count as f64
    } else {
        0.0
    };
    let marker_body_x = if segment.first().is_some_and(|glyph| {
        matches!(
            glyph.text.as_str(),
            "•" | "●" | "■" | "◆" | "□" | "❖" | "▪" | "◦"
        )
    }) {
        segment.get(1).map_or(0.0, |glyph| glyph.bbox[0])
    } else {
        0.0
    };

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
        baseline,
        marker_body_x,
        font_size: style.font_size,
        font_name: style.font_name.clone(),
        bold: style.bold,
        italic: style.italic,
        color: style.color.clone(),
        runs,
    })
}

/// Detect vertical column gutters: x-strips that are crossed by glyphs in far
/// fewer text rows than the median strip. Two-column papers keep such a strip
/// empty across the body while titles or full-width notes cross it; justified
/// word spaces of a single-column page never create a persistent empty strip.
///
/// Returns `None` when the page is too sparse to judge (too few rows or most
/// x positions empty); the caller then falls back to the wide-gap heuristic.
fn detect_column_gutters(rows: &[Row]) -> Option<Vec<(f64, f64)>> {
    if rows.len() < 4 {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for row in rows {
        for glyph in &row.glyphs {
            if glyph.bbox[0].is_finite() && glyph.bbox[2].is_finite() {
                min_x = min_x.min(glyph.bbox[0]);
                max_x = max_x.max(glyph.bbox[2]);
            }
        }
    }
    if !min_x.is_finite() || !max_x.is_finite() || max_x - min_x < 20.0 {
        return None;
    }
    let start = min_x.floor();
    let end = max_x.ceil();
    let span = end - start;
    if !span.is_finite() || span <= 0.0 {
        return None;
    }
    // Scale bins up on huge pages instead of allocating one bin per point.
    let bin_width = (span / MAX_COVERAGE_BINS as f64).max(1.0);
    let bin_count = ((span / bin_width).ceil() as usize).clamp(1, MAX_COVERAGE_BINS);
    // Count glyph centres per bin: columns fill their bins densely. A real
    // gutter is a deep valley compared with both adjacent columns even when
    // full-width titles or captions cross it; a justified single-column page
    // has no persistent deep valley at all.
    let mut coverage = vec![0usize; bin_count];
    for row in rows {
        for glyph in &row.glyphs {
            if !glyph.bbox[0].is_finite() || !glyph.bbox[2].is_finite() {
                continue;
            }
            let center = (glyph.bbox[0] + glyph.bbox[2]) / 2.0;
            let bin = (((center - start) / bin_width).floor() as i64).clamp(0, bin_count as i64 - 1)
                as usize;
            coverage[bin] += 1;
        }
    }
    let min_width_bins = (MIN_GUTTER_WIDTH / bin_width).ceil().max(1.0) as usize;
    let mut gutters = find_column_gutters(&coverage, min_width_bins);
    if gutters.is_empty() {
        // Sparse pages (for example a short newsletter with two 10-line
        // columns) have only ~2 glyph centres per 1pt bin, so the gutter can
        // tie with the columns and centre valleys disappear. Fall back to
        // counting rows whose merged glyph intervals cover each bin: a gutter
        // crossed only by a few full-width elements then stands out.
        coverage.fill(0);
        let mut intervals: Vec<(f64, f64)> = Vec::new();
        let mut row_occupied = vec![false; bin_count];
        let mut touched: Vec<usize> = Vec::new();
        let mark = |interval: (f64, f64), row_occupied: &mut [bool], touched: &mut Vec<usize>| {
            let (a, b) = interval;
            let start_bin =
                (((a - start) / bin_width).floor() as i64).clamp(0, bin_count as i64 - 1) as usize;
            let end_bin =
                (((b - start) / bin_width).ceil() as i64).clamp(0, bin_count as i64) as usize;
            for (bin, occupied) in row_occupied
                .iter_mut()
                .enumerate()
                .take(end_bin)
                .skip(start_bin)
            {
                if !*occupied {
                    *occupied = true;
                    touched.push(bin);
                }
            }
        };
        for row in rows {
            intervals.clear();
            for glyph in &row.glyphs {
                let (x0, x1) = (glyph.bbox[0], glyph.bbox[2]);
                if x0.is_finite() && x1.is_finite() && x1 > x0 {
                    intervals.push((x0, x1));
                }
            }
            if intervals.is_empty() {
                continue;
            }
            intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
            touched.clear();
            let mut current: Option<(f64, f64)> = None;
            for (x0, x1) in intervals.iter().copied() {
                match current {
                    Some((a, b)) if x0 <= b + 0.05 => current = Some((a, b.max(x1))),
                    Some(interval) => {
                        mark(interval, &mut row_occupied, &mut touched);
                        current = Some((x0, x1));
                    }
                    None => current = Some((x0, x1)),
                }
            }
            if let Some(interval) = current {
                mark(interval, &mut row_occupied, &mut touched);
            }
            for &bin in &touched {
                coverage[bin] += 1;
                row_occupied[bin] = false;
            }
        }
        gutters = find_column_gutters(&coverage, min_width_bins);
    }
    // A page dense enough to evaluate columns but with no valleys is a normal
    // single-column page: return an empty gutter list (not `None`), so rows
    // are not split by the wide-gap fallback (justified text can stretch word
    // spaces to 30-50pt).
    Some(
        gutters
            .into_iter()
            .map(|(run_start, run_end)| {
                (
                    start + run_start as f64 * bin_width,
                    start + run_end as f64 * bin_width,
                )
            })
            .collect(),
    )
}

/// Find deep, wide valleys in a coverage profile.
///
/// `min_width_bins` is the minimum low-run width in bins (one 1pt bin per
/// point on normal pages, larger on scaled huge pages). For every threshold
/// the profile is split into maximal low runs. A run is a column gutter when
/// it is wide enough, does not touch the outer edges, is at most
/// [`GUTTER_SIDE_RATIO`] of the average coverage on both adjacent strips, and
/// is not nested in a wider accepted valley.
pub(crate) fn find_column_gutters(
    coverage: &[usize],
    min_width_bins: usize,
) -> Vec<(usize, usize)> {
    let len = coverage.len();
    let min_width_bins = min_width_bins.max(1);
    if len < min_width_bins * 2 {
        return Vec::new();
    }
    let max_threshold = coverage.iter().copied().max().unwrap_or(0).min(80);
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    for threshold in 0..=max_threshold {
        let mut index = 0usize;
        while index < len {
            if coverage[index] > threshold {
                index += 1;
                continue;
            }
            let run_start = index;
            while index < len && coverage[index] <= threshold {
                index += 1;
            }
            if run_start == 0 || index >= len {
                continue;
            }
            if (index - run_start) < min_width_bins {
                continue;
            }
            let left_start = run_start.saturating_sub(GUTTER_SIDE_WINDOW);
            let right_end = (index + GUTTER_SIDE_WINDOW).min(len);
            if left_start >= run_start || index >= right_end {
                continue;
            }
            let left_avg = coverage[left_start..run_start].iter().sum::<usize>() as f64
                / (run_start - left_start) as f64;
            let right_avg = coverage[index..right_end].iter().sum::<usize>() as f64
                / (right_end - index) as f64;
            let side = left_avg.min(right_avg);
            if side <= 0.0 {
                continue;
            }
            let run_max = coverage[run_start..index]
                .iter()
                .copied()
                .max()
                .unwrap_or(0) as f64;
            if run_max > GUTTER_SIDE_RATIO * side {
                continue;
            }
            candidates.push((run_start, index));
        }
    }
    candidates.sort_by(|a, b| (b.1 - b.0).cmp(&(a.1 - a.0)).then_with(|| a.0.cmp(&b.0)));
    let mut selected: Vec<(usize, usize)> = Vec::new();
    for candidate in candidates {
        if selected
            .iter()
            .any(|&(start, end)| candidate.0 < end && start < candidate.1)
        {
            continue;
        }
        selected.push(candidate);
    }
    selected.sort_by_key(|&(start, _)| start);
    selected
}

/// Group PDF characters into visual lines with styled runs.
///
/// Whitespace-only, control and collapsed characters are never rendered as
/// glyphs. Rows are clustered by baseline and split into separate lines at
/// persistent column gutters (or wide gaps on sparse pages). Runs merge
/// adjacent glyphs with the same cleaned font, rounded size,
/// bold/italic/underline and colour; word spaces come from PDFium's space
/// characters (real or synthetic) in content order, falling back to
/// inter-glyph gaps only on rows that have no space markers at all.
pub fn lines_from_chars(chars: &[PdfChar]) -> Vec<TextLine> {
    let rows = build_rows(chars);
    let gutters = detect_column_gutters(&rows);
    lines_from_rows(chars, rows, gutters)
}

/// Build lines from glyphs inside the page box, dropping off-page glyphs
/// (PDFium may return unclamped coordinates far outside the page, which must
/// not grow row boxes or coverage arrays).
pub fn lines_from_chars_in_page(
    chars: &[PdfChar],
    page_width: f64,
    page_height: f64,
) -> Vec<TextLine> {
    if !(page_width.is_finite() && page_height.is_finite() && page_width > 0.0 && page_height > 0.0)
    {
        return lines_from_chars(chars);
    }
    let margin = (PAGE_GLYPH_MARGIN_RATIO * page_width.max(page_height))
        .clamp(PAGE_GLYPH_MARGIN_MIN, PAGE_GLYPH_MARGIN_MAX);
    let filtered: Vec<PdfChar> = chars
        .iter()
        .filter(|ch| {
            if !ch.bbox.iter().all(|value| value.is_finite()) {
                return false;
            }
            let center_x = (ch.bbox[0] + ch.bbox[2]) / 2.0;
            let center_y = (ch.bbox[1] + ch.bbox[3]) / 2.0;
            center_x >= -margin
                && center_x <= page_width + margin
                && center_y >= -margin
                && center_y <= page_height + margin
        })
        .cloned()
        .collect();
    lines_from_chars(&filtered)
}

fn build_rows(chars: &[PdfChar]) -> Vec<Row> {
    let mut glyphs: Vec<Glyph> = Vec::new();
    for (order, ch) in chars.iter().enumerate() {
        if ch.rotated || is_space_char(ch) {
            continue;
        }
        if let Some(glyph) = glyph_from_char(ch, order) {
            glyphs.push(glyph);
        }
    }

    glyphs.sort_by(|a, b| {
        a.bbox[3]
            .total_cmp(&b.bbox[3])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });

    // PDFium gives each glyph its text origin baseline (accurate for every
    // glyph, including quotes and punctuation). PDFium loose boxes, on the
    // other hand, use the full font ascent..descent for every glyph, so lines
    // with tight leading overlap and a row's bottom-based band cascades across
    // adjacent lines and columns (for example a 14pt box on 13.2pt leading).
    // Group by the origin baseline when available, falling back to the box
    // bottom for synthetic chars/tests without an origin. The band fallback
    // stays only for origin-less glyphs (e.g. tight quote boxes).
    let mut rows: Vec<Row> = Vec::new();
    for glyph in glyphs {
        let bottom = glyph.bbox[3];
        let reference = if glyph.baseline > 0.0 {
            glyph.baseline
        } else {
            bottom
        };
        let glyph_center = (glyph.bbox[1] + glyph.bbox[3]) / 2.0;
        let mut best: Option<(usize, f64)> = None;
        for (index, row) in rows.iter().enumerate() {
            let smaller = glyph.font_size.min(row.font_size);
            let larger = glyph.font_size.max(row.font_size);
            // Real super/subscripts are at least half the body size; tiny
            // figure labels (font size 1) must not capture body descenders.
            let tolerance = if smaller < larger * 0.85 && smaller >= larger * 0.5 {
                ROW_SCRIPT_TOLERANCE * smaller
            } else {
                ROW_BASELINE_TOLERANCE * smaller
            };
            let distance = (reference - row.baseline).abs();
            // Origin-less floating glyphs (tight bounds) may sit above the
            // baseline but inside the row's vertical band; keep them there.
            let inside_band = glyph.baseline <= 0.0
                && glyph_center >= row.top - 0.5
                && glyph_center <= row.bottom + 0.5;
            if (distance <= tolerance || inside_band)
                && best.is_none_or(|(_, best_distance)| distance < best_distance)
            {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, _)) => {
                let row = &mut rows[index];
                row.top = row.top.min(glyph.bbox[1]);
                row.bottom = row.bottom.max(glyph.bbox[3]);
                row.baseline_sum += reference;
                row.font_size = row.font_size.max(glyph.font_size);
                row.glyphs.push(glyph);
                row.baseline = row.baseline_sum / row.glyphs.len() as f64;
            }
            None => rows.push(Row {
                top: glyph.bbox[1],
                bottom: glyph.bbox[3],
                baseline: reference,
                baseline_sum: reference,
                font_size: glyph.font_size,
                glyphs: vec![glyph],
            }),
        }
    }
    merge_floating_rows(&mut rows);
    merge_script_rows(&mut rows);
    rows.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
    rows
}

fn row_x_bounds(row: &Row) -> (f64, f64) {
    let mut x0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    for glyph in &row.glyphs {
        x0 = x0.min(glyph.bbox[0]);
        x1 = x1.max(glyph.bbox[2]);
    }
    (x0, x1)
}

/// Attach superscript/subscript rows (e.g. the footnote marker `1` after a
/// word, math exponents) to the surrounding base line. Main-line glyphs are
/// sorted first by their lower box bottom, so a raised script glyph often
/// creates a small separate row before its base line exists; this pass merges
/// such rows when the candidate is script-sized, sits within script baseline
/// tolerance and lies horizontally inside/next to the base row.
fn merge_script_rows(rows: &mut Vec<Row>) {
    'outer: loop {
        for index in 0..rows.len() {
            let candidate = &rows[index];
            if candidate.glyphs.is_empty() {
                continue;
            }
            let (cand_x0, cand_x1) = row_x_bounds(candidate);
            let mut target = None;
            for (other_index, other) in rows.iter().enumerate() {
                if other_index == index || other.glyphs.is_empty() {
                    continue;
                }
                if candidate.font_size >= other.font_size * 0.85
                    || candidate.font_size < other.font_size * 0.5
                {
                    continue;
                }
                let distance = (candidate.baseline - other.baseline).abs();
                if distance > ROW_SCRIPT_TOLERANCE * candidate.font_size {
                    continue;
                }
                let (other_x0, other_x1) = row_x_bounds(other);
                let tolerance = 1.5 * other.font_size;
                if cand_x0 >= other_x0 - tolerance && cand_x1 <= other_x1 + tolerance {
                    target = Some(other_index);
                    break;
                }
            }
            if let Some(other_index) = target {
                let moved = rows.remove(index);
                let other_index = if other_index > index {
                    other_index - 1
                } else {
                    other_index
                };
                let row = &mut rows[other_index];
                row.top = row.top.min(moved.top);
                row.bottom = row.bottom.max(moved.bottom);
                row.baseline_sum += moved.baseline_sum;
                row.font_size = row.font_size.max(moved.font_size);
                row.glyphs.extend(moved.glyphs);
                row.baseline = row.baseline_sum / row.glyphs.len() as f64;
                continue 'outer;
            }
        }
        break;
    }
}

/// Attach punctuation rows that have no ascenders (quotation marks, apostrophes)
/// to the full text row whose vertical band contains them. Those glyphs are
/// sorted before letters (their bottom is above the baseline), so baseline
/// clustering creates a separate tiny row for them; merging restores the
/// spaces that PDFium recorded around the quotation marks.
fn merge_floating_rows(rows: &mut Vec<Row>) {
    'outer: loop {
        for index in 0..rows.len() {
            let candidate = &rows[index];
            let mut target = None;
            for (other_index, other) in rows.iter().enumerate() {
                if other_index == index {
                    continue;
                }
                let contained = candidate.top >= other.top - 0.5
                    && candidate.bottom <= other.bottom + 0.5
                    && (other.bottom - other.top) > (candidate.bottom - candidate.top) + 0.5;
                let distance = (candidate.baseline - other.baseline).abs();
                // Use the smaller font size: a row set in a large display font
                // must not swallow a small-font text row that fits inside its
                // tall vertical band (e.g. the 6pt Treasury line inside the
                // 24pt "1040" band).
                let limit = 0.6 * candidate.font_size.min(other.font_size);
                if contained && distance <= limit {
                    target = Some(other_index);
                    break;
                }
            }
            if let Some(other_index) = target {
                let moved = rows.remove(index);
                let other_index = if other_index > index {
                    other_index - 1
                } else {
                    other_index
                };
                let row = &mut rows[other_index];
                row.top = row.top.min(moved.top);
                row.bottom = row.bottom.max(moved.bottom);
                row.baseline_sum += moved.baseline_sum;
                row.font_size = row.font_size.max(moved.font_size);
                row.glyphs.extend(moved.glyphs);
                row.baseline = row.baseline_sum / row.glyphs.len() as f64;
                continue 'outer;
            }
        }
        break;
    }
}

fn lines_from_rows(
    chars: &[PdfChar],
    rows: Vec<Row>,
    gutters: Option<Vec<(f64, f64)>>,
) -> Vec<TextLine> {
    // Rotated glyphs (margin stamps, vertical table headers) belong to tables
    // or are ignored like the native engine does. They still act as barriers
    // in the content order so spaces adjacent to them never associate with
    // horizontal glyphs.
    let is_space: Vec<bool> = chars
        .iter()
        .map(|ch| !ch.rotated && is_space_char(ch))
        .collect();
    let total = chars.len();
    let mut prev_non_space: Vec<Option<usize>> = vec![None; total];
    let mut next_non_space: Vec<Option<usize>> = vec![None; total];
    let mut last_visible: Option<usize> = None;
    for (index, &space) in is_space.iter().enumerate() {
        prev_non_space[index] = last_visible;
        if !space {
            last_visible = Some(index);
        }
    }
    let mut next_visible: Option<usize> = None;
    for index in (0..total).rev() {
        next_non_space[index] = next_visible;
        if !is_space[index] {
            next_visible = Some(index);
        }
    }
    // Each maximal run of spaces marks the pair of visible characters around
    // it in text-page order.
    let mut space_pairs: HashSet<(usize, usize)> = HashSet::new();
    for index in 0..total {
        if !is_space[index] || (index > 0 && is_space[index - 1]) {
            continue;
        }
        if let (Some(a), Some(b)) = (prev_non_space[index], next_non_space[index]) {
            space_pairs.insert((a.min(b), a.max(b)));
        }
    }

    let mut lines = Vec::new();
    for mut row in rows {
        row.glyphs.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        let use_markers = row
            .glyphs
            .windows(2)
            .any(|pair| gap_has_space_marker(&pair[0], &pair[1], &space_pairs));
        let mut segments: Vec<Vec<&Glyph>> = Vec::new();
        for glyph in &row.glyphs {
            if let Some(segment) = segments.last_mut() {
                let prev = *segment.last().expect("segment is never empty");
                let gap = glyph.bbox[0] - prev.bbox[2];
                let max_font = prev.font_size.max(glyph.font_size);
                let very_wide_gap = gap > SPLIT_MIN_GAP.max(WIDE_SPLIT_FONT_FACTOR * max_font);
                let split = very_wide_gap
                    || match &gutters {
                        // With a full page of rows, only persistent column
                        // gutters split lines; justified text can stretch a word
                        // gap to any width (the arctic book reaches ~50pt).
                        Some(gutters) => gutters.iter().any(|&(g0, g1)| {
                            let center = (g0 + g1) / 2.0;
                            prev.bbox[2] <= center
                                && glyph.bbox[0] >= center
                                && gap > (0.8 * (g1 - g0)).max(4.0)
                        }),
                        None => gap > SPLIT_MIN_GAP.max(SPLIT_FONT_FACTOR * max_font),
                    };
                if split {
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
            if let Some(line) = line_from_segment(&segment, &space_pairs, use_markers) {
                lines.push(line);
            }
        }
    }
    lines
}
