//! Visual lines → logical blocks and running furniture.
//!
//! Port of PdfToAll `ingest.py` block heuristics (`_body_size`,
//! `_match_list_marker`, `_strip_furniture`, `_block_alignment`,
//! `_line_alignment_hint`, `_heading_level`, `_blocks_from_lines`), adapted to
//! the `TextLine` contract (top-left PDF points, no rotation/marker fields).
//! Blocks produced here are always logical (`ocr_line` stays `false`).

use std::collections::{HashMap, HashSet};

use unidoc_model::{Block, BlockKind, TextLine, TextRun};

/// Legacy vertical gap ratio from `ingest.py`; the grouping rule ports the
/// actual `0.95 * max(prev.size, line.size)` threshold below.
pub const GAP_FACTOR: f64 = 1.55;
/// Size ratio above which a line starts a heading (`ingest.py::HEADING_RATIO`).
pub const HEADING_RATIO: f64 = 1.18;
/// Top/bottom page strip where running headers and footers live.
pub const EDGE_BAND: f64 = 0.08;

/// Vertical gap over the larger line size that starts a new block. PDFium
/// ink boxes are tight (a line without descenders is only ~0.75em tall), so
/// normal leading at 1.6-1.9em produces ~1.0-1.2em bbox gaps.
const MAX_GROUP_GAP: f64 = 1.25;
/// Maximum top-to-top pitch inside one paragraph (2em). OCR boxes estimate
/// font_size = height/0.9, so widely separated OCR lines at >2.1em stay apart
/// even though their bbox gap alone resembles tight PDF leading.
const MAX_TOP_PITCH: f64 = 2.0;
/// Size difference that breaks a paragraph group.
const GROUP_SIZE_TOLERANCE: f64 = 0.6;
/// Minimum horizontal overlap (relative to the narrower line) to keep grouping.
const GROUP_OVERLAP: f64 = 0.35;

const BULLET_PREFIXES: [char; 8] = ['•', '·', '●', '▪', '-', '*', '\u{2014}', '\u{2013}'];
const DASH_MARKERS: [char; 3] = ['-', '\u{2013}', '\u{2014}'];

const HEADING_ONE_WORDS: [&str; 7] = [
    "ВВЕДЕНИЕ",
    "ЗАКЛЮЧЕНИЕ",
    "СОДЕРЖАНИЕ",
    "ОГЛАВЛЕНИЕ",
    "БИБЛИОГРАФИЧЕСКИЙ СПИСОК",
    "СПИСОК ЛИТЕРАТУРЫ",
    "ПРИЛОЖЕНИЕ",
];

fn x0(line: &TextLine) -> f64 {
    line.bbox[0]
}

fn top(line: &TextLine) -> f64 {
    line.bbox[1]
}

fn x1(line: &TextLine) -> f64 {
    line.bbox[2]
}

fn bottom(line: &TextLine) -> f64 {
    line.bbox[3]
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Python `" ".join(text.split())`.
fn normalize_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Python `statistics.median` over a non-empty or empty float list.
fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    }
}

/// Hyphen that allows joining the next line without a space. The soft hyphen
/// is the `ingest.py` rule; `¬` is accepted as the plan's spelling of it.
fn is_continuation_hyphen(ch: char) -> bool {
    matches!(ch, '-' | '\u{00ad}' | '\u{00ac}')
}

fn ends_with_continuation_hyphen(text: &str) -> bool {
    text.chars().last().is_some_and(is_continuation_hyphen)
}

fn is_cyrillic_letter(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0400..=0x052F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F
    )
}

/// True when a line-break hyphen joins two Latin-script word parts (soft
/// hyphenation, as in English papers: "learn-" + "ing" -> "learning"). In
/// Cyrillic typography a compound hyphen at the line break is genuine and is
/// kept ("транспортно-" + "логистических" -> "транспортно-логистических").
fn dehyphenate_line_break(prev: &str, next: &str) -> bool {
    let before = prev
        .trim_end()
        .trim_end_matches(is_continuation_hyphen)
        .chars()
        .rev()
        .find(|ch| ch.is_alphabetic());
    let after = next.chars().find(|ch| ch.is_alphabetic());
    match (before, after) {
        (Some(a), Some(b)) => !is_cyrillic_letter(a) && !is_cyrillic_letter(b),
        _ => false,
    }
}

fn ends_with_any(text: &str, chars: &[char]) -> bool {
    text.chars().last().is_some_and(|ch| chars.contains(&ch))
}

fn is_dash_marker(ch: char) -> bool {
    DASH_MARKERS.contains(&ch)
}

fn match_numbered_marker(text: &str) -> Option<(String, String)> {
    let mut end = 0usize;
    let mut digits = 0usize;
    for (index, ch) in text.char_indices() {
        if digits < 3 && ch.is_ascii_digit() {
            digits += 1;
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    let rest = &text[end..];
    let sep = rest.chars().next()?;
    if sep != '.' && sep != ')' {
        return None;
    }
    let after = &rest[sep.len_utf8()..];
    if !after.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    Some((
        text[..end + sep.len_utf8()].to_string(),
        after.trim().to_string(),
    ))
}

fn match_lettered_marker(text: &str) -> Option<(String, String)> {
    let mut chars = text.chars();
    let letter = chars.next()?;
    let is_letter =
        letter.is_ascii_alphabetic() || matches!(letter, 'а'..='я' | 'ё' | 'А'..='Я' | 'Ё');
    if !is_letter || chars.next()? != ')' {
        return None;
    }
    let consumed = letter.len_utf8() + 1;
    let rest = &text[consumed..];
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    Some((text[..consumed].to_string(), rest.trim().to_string()))
}

/// Return `(marker, item_text)` when a line opens like a list item.
///
/// Mirrors `ingest.py::_match_list_marker`: numbered (`1.`, `2)`) and lettered
/// (`a)`) markers need trailing whitespace; dash/star bullets reject glued text
/// (`-5 градусов`, `*Equal contribution`); an em dash followed by a second em
/// dash is Russian dialogue prose, not a list item; dash markers normalize to
/// `•`.
pub fn match_list_marker(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(found) = match_numbered_marker(trimmed) {
        return Some(found);
    }
    if let Some(found) = match_lettered_marker(trimmed) {
        return Some(found);
    }
    let ch = trimmed.chars().next()?;
    if !BULLET_PREFIXES.contains(&ch) {
        return None;
    }
    let rest = &trimmed[ch.len_utf8()..];
    let rest = if is_dash_marker(ch) || ch == '*' {
        if !rest.chars().next().is_some_and(char::is_whitespace) {
            return None;
        }
        let rest = rest.trim_start();
        if ch == '\u{2014}' && rest.contains('\u{2014}') {
            return None;
        }
        rest
    } else {
        rest.trim_start()
    };
    if rest.is_empty() {
        return None;
    }
    let marker = if is_dash_marker(ch) {
        "•".to_string()
    } else {
        ch.to_string()
    };
    Some((marker, rest.to_string()))
}

fn is_bullet(text: &str) -> bool {
    match_list_marker(text).is_some()
}

fn is_metadata_line(text: &str) -> bool {
    let low = text.to_lowercase();
    ["удк", "ббк", "isbn", "issn", "udc"].iter().any(|prefix| {
        low.strip_prefix(prefix).is_some_and(|rest| {
            rest.chars()
                .next()
                .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'))
        })
    })
}

/// `^(\d+(?:\.\d+)+)\.?\s+` → number of dotted groups (`2.1` → 1).
fn subsection_dots(text: &str) -> Option<usize> {
    let mut pos = 0usize;
    for (index, ch) in text.char_indices() {
        if ch.is_ascii_digit() {
            pos = index + ch.len_utf8();
        } else {
            break;
        }
    }
    if pos == 0 {
        return None;
    }
    let mut dots = 0usize;
    while text[pos..].starts_with('.') {
        let after_dot = pos + 1;
        let mut digit_end = after_dot;
        for (offset, ch) in text[after_dot..].char_indices() {
            if ch.is_ascii_digit() {
                digit_end = after_dot + offset + ch.len_utf8();
            } else {
                break;
            }
        }
        if digit_end == after_dot {
            break;
        }
        dots += 1;
        pos = digit_end;
    }
    if dots == 0 {
        return None;
    }
    if text[pos..].starts_with('.') {
        pos += 1;
    }
    if !text[pos..].chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    Some(dots)
}

fn starts_with_chapter_word(text: &str) -> bool {
    let low = text.to_lowercase();
    ["глава", "chapter"].iter().any(|word| {
        low.strip_prefix(word).is_some_and(|rest| {
            rest.chars()
                .next()
                .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'))
        })
    })
}

fn contains_initial(text: &str) -> bool {
    let mut prev: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let boundary = prev.is_none_or(|p| !(p.is_alphanumeric() || p == '_'));
        let is_upper = matches!(ch, 'А'..='Я' | 'Ё' | 'A'..='Z');
        if boundary && is_upper && chars.peek() == Some(&'.') {
            return true;
        }
        prev = Some(ch);
    }
    false
}

/// True when the text alone signals a heading: a numbered subsection (`2.1`),
/// a `ГЛАВА`/`CHAPTER` prefix, a standard section word or a multi-word ALL
/// CAPS line without initials. Used to keep heading font sizes out of the OCR
/// body-size snap.
pub(crate) fn looks_like_heading_text(text: &str) -> bool {
    let stripped = normalize_ws(text);
    if stripped.is_empty() {
        return false;
    }
    if subsection_dots(&stripped).is_some() || starts_with_chapter_word(&stripped) {
        return true;
    }
    let upper = stripped.to_uppercase();
    if HEADING_ONE_WORDS.contains(&upper.as_str()) {
        return true;
    }
    stripped == upper
        && stripped.chars().any(char::is_alphabetic)
        && stripped.chars().count() >= 16
        && stripped.split_whitespace().count() >= 2
        && !contains_initial(&stripped)
}

/// Classify a heading text into a 1-based heading level.
///
/// Port of `ingest.py::_heading_level`: subsections `2.1 ...` use `1 + dots`
/// capped at 4; `ГЛАВА`/`CHAPTER` and standard section words are level 1;
/// multi-word ALL CAPS lines without initials are level 1; anything else keeps
/// `default_level` (invalid levels fall back to 3).
pub fn heading_level(text: &str, default_level: u8) -> u8 {
    let stripped = normalize_ws(text);
    if stripped.is_empty() {
        return default_level;
    }
    if let Some(dots) = subsection_dots(&stripped) {
        return (1 + dots).min(4) as u8;
    }
    if starts_with_chapter_word(&stripped) {
        return 1;
    }
    let upper = stripped.to_uppercase();
    if HEADING_ONE_WORDS.contains(&upper.as_str()) {
        return 1;
    }
    if stripped == upper
        && stripped.chars().any(char::is_alphabetic)
        && stripped.chars().count() >= 16
        && stripped.split_whitespace().count() >= 2
        && !contains_initial(&stripped)
    {
        return 1;
    }
    if (1..=4).contains(&default_level) {
        default_level
    } else {
        3
    }
}

/// Most common font size weighted by how many characters carry it.
///
/// Port of `ingest.py::_body_size`; an empty slice yields 10.0. Ties keep the
/// size that appeared first, matching Python dictionary insertion order.
pub fn body_size(lines: &[TextLine]) -> f64 {
    let mut weights: Vec<(f64, usize)> = Vec::new();
    for line in lines {
        let size = round1(line.font_size);
        let weight = line.text.chars().count();
        if let Some(entry) = weights.iter_mut().find(|(known, _)| *known == size) {
            entry.1 += weight;
        } else {
            weights.push((size, weight));
        }
    }
    let mut best: Option<(f64, usize)> = None;
    for (size, weight) in weights {
        if best.is_none_or(|(_, best_weight)| weight > best_weight) {
            best = Some((size, weight));
        }
    }
    best.map_or(10.0, |(size, _)| size)
}

fn line_all_bold(line: &TextLine) -> bool {
    let mut has_runs = false;
    for run in &line.runs {
        if !run.text.trim().is_empty() {
            has_runs = true;
            if !run.bold {
                return false;
            }
        }
    }
    if has_runs {
        true
    } else {
        line.bold
    }
}

/// Guess centered/right alignment for a single visual line from page geometry.
fn line_alignment_hint(line: &TextLine, page_width: f64) -> &'static str {
    if page_width <= 0.0 {
        return "";
    }
    let width = x1(line) - x0(line);
    if width <= 1.0 {
        return "";
    }
    let center = (x0(line) + x1(line)) / 2.0;
    if width < page_width * 0.74
        && x0(line) >= page_width * 0.135
        && (center - page_width / 2.0).abs() <= 3.0_f64.max(page_width * 0.015)
    {
        return "center";
    }
    if x0(line) > page_width * 0.55
        && x1(line) >= page_width * 0.82
        && width < page_width * 0.34
        && center > page_width / 2.0
    {
        return "right";
    }
    ""
}

fn min_max(values: impl Iterator<Item = f64>) -> (f64, f64) {
    values.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
        (lo.min(v), hi.max(v))
    })
}

fn block_alignment(lines: &[&TextLine], page_width: f64) -> &'static str {
    if lines.is_empty() {
        return "left";
    }
    if lines.len() == 1 {
        let hint = line_alignment_hint(lines[0], page_width);
        return if hint.is_empty() { "left" } else { hint };
    }
    let centers: Vec<f64> = lines
        .iter()
        .map(|line| (x0(line) + x1(line)) / 2.0)
        .collect();
    let lefts: Vec<f64> = lines.iter().map(|line| x0(line)).collect();
    let rights: Vec<f64> = lines.iter().map(|line| x1(line)).collect();
    let widths: Vec<f64> = lines.iter().map(|line| x1(line) - x0(line)).collect();
    let (center_min, center_max) = min_max(centers.iter().copied());
    let (width_min, width_max) = min_max(widths.iter().copied());
    if center_max - center_min <= 3.0 && width_max - width_min > 4.0 {
        return "center";
    }
    let (cont_left, cont_max) = min_max(lefts[1..].iter().copied());
    let continuation_stable = cont_max - cont_left <= 2.5;
    let near_left_margin = page_width <= 0.0 || cont_left <= page_width * 0.38;
    let (nonlast_min, nonlast_max) = min_max(rights[..rights.len() - 1].iter().copied());
    let nonlast_aligned = nonlast_max - nonlast_min <= 2.5;
    if continuation_stable
        && near_left_margin
        && nonlast_aligned
        && *rights.last().unwrap_or(&0.0) <= nonlast_max + 2.5
    {
        return "justify";
    }
    let (right_min, right_max) = min_max(rights.iter().copied());
    let (left_min, left_max) = min_max(lefts.iter().copied());
    if right_max - right_min <= 2.5 && width_max - width_min > 4.0 && left_max - left_min > 4.0 {
        return "right";
    }
    "left"
}

/// `TOC_LEADER_RE`: `…{2,}`, `.{4,}` or four dots with optional whitespace.
fn has_toc_leader(text: &str) -> bool {
    let mut dots = 0usize;
    let mut ellipsis = 0usize;
    for ch in text.chars() {
        if ch == '.' {
            dots += 1;
            ellipsis = 0;
            if dots >= 4 {
                return true;
            }
        } else if ch == '…' {
            ellipsis += 1;
            dots = 0;
            if ellipsis >= 2 {
                return true;
            }
        } else if ch.is_whitespace() {
            ellipsis = 0;
        } else {
            dots = 0;
            ellipsis = 0;
        }
    }
    false
}

/// `TOC_ENTRY_END_RE`: two or more consecutive dots/ellipses followed by
/// optional dot/ellipsis/whitespace and a page number at the end.
fn is_toc_entry_end(text: &str) -> bool {
    let trimmed = text.trim_end();
    let without_digits = trimmed.trim_end_matches(|ch: char| ch.is_ascii_digit());
    if without_digits.len() == trimmed.len() {
        return false;
    }
    let mut start = without_digits.len();
    for (index, ch) in without_digits.char_indices().rev() {
        if ch == '.' || ch == '…' || ch.is_whitespace() {
            start = index;
        } else {
            break;
        }
    }
    let mut prev_leader = false;
    for ch in without_digits[start..].chars() {
        let leader = ch == '.' || ch == '…';
        if leader && prev_leader {
            return true;
        }
        prev_leader = leader;
    }
    false
}

/// Rejoin same-row fragments split by column-gutter/wide-gap detection on a
/// TOC page (justified titles with wide word spaces and separate page-number
/// segments) into one visual line.
fn merge_toc_row_fragments(lines: &[&TextLine]) -> Vec<TextLine> {
    struct RowAcc<'a> {
        center: f64,
        size: f64,
        fragments: Vec<&'a TextLine>,
    }
    let mut rows: Vec<RowAcc<'_>> = Vec::new();
    for &line in lines {
        let center = (line.bbox[1] + line.bbox[3]) / 2.0;
        let mut best: Option<(usize, f64)> = None;
        for (index, row) in rows.iter().enumerate() {
            let tolerance = (row.size.max(line.font_size) * 0.6).max(1.5);
            let distance = (center - row.center).abs();
            if distance <= tolerance && best.is_none_or(|(_, best)| distance < best) {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, _)) => {
                let row = &mut rows[index];
                let count = row.fragments.len() as f64;
                row.center = (row.center * count + center) / (count + 1.0);
                row.size = row.size.max(line.font_size);
                row.fragments.push(line);
            }
            None => rows.push(RowAcc {
                center,
                size: line.font_size,
                fragments: vec![line],
            }),
        }
    }
    rows.sort_by(|a, b| a.center.total_cmp(&b.center));
    let mut out: Vec<TextLine> = Vec::with_capacity(rows.len());
    for mut row in rows {
        row.fragments
            .sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        if let Some(&first) = row.fragments.first() {
            if row.fragments.len() == 1 {
                out.push(first.clone());
                continue;
            }
            let mut merged = first.clone();
            for fragment in row.fragments.iter().skip(1) {
                merged.text = format!("{} {}", merged.text.trim_end(), fragment.text.trim());
                merged.bbox[0] = merged.bbox[0].min(fragment.bbox[0]);
                merged.bbox[1] = merged.bbox[1].min(fragment.bbox[1]);
                merged.bbox[2] = merged.bbox[2].max(fragment.bbox[2]);
                merged.bbox[3] = merged.bbox[3].max(fragment.bbox[3]);
                if let Some(last) = merged.runs.last_mut() {
                    if !last.text.ends_with(char::is_whitespace) {
                        last.text.push(' ');
                    }
                }
                merged.runs.extend(fragment.runs.iter().cloned());
            }
            out.push(merged);
        }
    }
    out
}

fn is_caption_prefix(text: &str) -> bool {
    let low = text.to_lowercase();
    ["figure", "fig.", "table", "рис", "табл"]
        .iter()
        .any(|prefix| low.starts_with(prefix))
}

fn record(entries: &mut Vec<(String, usize)>, key: &str, weight: usize) {
    if key.is_empty() || weight == 0 {
        return;
    }
    if let Some(entry) = entries.iter_mut().find(|(known, _)| known == key) {
        entry.1 += weight;
    } else {
        entries.push((key.to_string(), weight));
    }
}

fn dominant(entries: &[(String, usize)]) -> String {
    let mut best: Option<(&str, usize)> = None;
    for (key, weight) in entries {
        if best.is_none_or(|(_, best_weight)| *weight > best_weight) {
            best = Some((key.as_str(), *weight));
        }
    }
    best.map_or_else(String::new, |(key, _)| key.to_string())
}

fn same_style(a: &TextRun, b: &TextRun) -> bool {
    a.font_name == b.font_name
        && a.font_size == b.font_size
        && a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.color == b.color
}

fn push_run(runs: &mut Vec<TextRun>, run: TextRun) {
    if run.text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut() {
        if same_style(last, &run) {
            last.text.push_str(&run.text);
            return;
        }
    }
    runs.push(run);
}

fn append_separator(runs: &mut Vec<TextRun>) {
    if let Some(last) = runs.last_mut() {
        last.text.push(' ');
    } else {
        runs.push(TextRun {
            text: " ".to_string(),
            ..Default::default()
        });
    }
}

fn trim_runs_start(runs: &mut Vec<TextRun>) {
    while let Some(first) = runs.first_mut() {
        let trimmed = first.text.trim_start();
        if trimmed.len() == first.text.len() {
            break;
        }
        if trimmed.is_empty() {
            runs.remove(0);
        } else {
            let cut = first.text.len() - trimmed.len();
            first.text.drain(..cut);
            break;
        }
    }
}

fn remove_leading_chars(runs: &mut Vec<TextRun>, count: usize) {
    let mut remaining = count;
    while remaining > 0 {
        let Some(first) = runs.first_mut() else {
            break;
        };
        let chars = first.text.chars().count();
        if chars <= remaining {
            remaining -= chars;
            runs.remove(0);
        } else {
            let cut = first
                .text
                .char_indices()
                .nth(remaining)
                .map_or(first.text.len(), |(index, _)| index);
            first.text.drain(..cut);
            remaining = 0;
        }
    }
}

/// Remove the list marker (and separating whitespace) from the start of the
/// glued line runs so a bullet block's `runs` spell `text` without the marker.
fn strip_bullet_prefix_from_runs(runs: &mut Vec<TextRun>, prefix: &str) {
    let marker: String = prefix.chars().filter(|ch| !ch.is_whitespace()).collect();
    if marker.is_empty() {
        return;
    }
    let raw: String = runs.iter().map(|run| run.text.as_str()).collect();
    if !raw.trim_start().starts_with(&marker) {
        return;
    }
    trim_runs_start(runs);
    remove_leading_chars(runs, marker.chars().count());
    trim_runs_start(runs);
}

/// Glue the styled runs of the lines that form one block, inserting a space
/// between lines unless the previous line ends with a hyphenation break.
fn glue_runs(cur: &[&TextLine]) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::new();
    let mut prev_piece: Option<String> = None;
    for line in cur {
        let piece = normalize_ws(&line.text);
        if piece.is_empty() {
            continue;
        }
        if let Some(prev) = prev_piece.as_deref() {
            if ends_with_continuation_hyphen(prev) {
                if dehyphenate_line_break(prev, &piece) {
                    strip_trailing_hyphen_from_runs(&mut runs);
                }
            } else {
                append_separator(&mut runs);
            }
        }
        if line.runs.is_empty() {
            push_run(
                &mut runs,
                TextRun {
                    text: line.text.clone(),
                    font_name: line.font_name.clone(),
                    font_size: line.font_size,
                    bold: line.bold,
                    italic: line.italic,
                    underline: false,
                    color: line.color.clone(),
                },
            );
        } else {
            for run in &line.runs {
                push_run(&mut runs, run.clone());
            }
        }
        prev_piece = Some(piece);
    }
    runs
}

/// Remove the trailing continuation hyphen from the last run when the line
/// break soft-hyphenated a word.
fn strip_trailing_hyphen_from_runs(runs: &mut Vec<TextRun>) {
    while let Some(last) = runs.last_mut() {
        if last.text.is_empty() {
            runs.pop();
            continue;
        }
        let trimmed = last.text.trim_end();
        if trimmed.chars().last().is_some_and(is_continuation_hyphen) {
            let mut chars: Vec<char> = last.text.chars().collect();
            while chars.last().is_some_and(|ch| ch.is_whitespace()) {
                chars.pop();
            }
            chars.pop();
            last.text = chars.into_iter().collect();
            if last.text.is_empty() {
                runs.pop();
            }
        }
        return;
    }
}

fn compute_first_line_indent(cur: &[&TextLine], size: f64) -> f64 {
    if cur.len() < 2 {
        return 0.0;
    }
    let mut continuation: Vec<f64> = cur[1..].iter().map(|line| x0(line)).collect();
    let base_left = median(&mut continuation);
    let indent = x0(cur[0]) - base_left;
    if indent > 4.0_f64.max(size * 0.4) {
        round2(indent)
    } else {
        0.0
    }
}

/// Parse `^(\d{1,3})\s+(.+)$` for the missing-dot numbered continuation rule.
fn parse_missing_dot_entry(text: &str) -> Option<(u32, &str)> {
    let mut end = 0usize;
    let mut digits = 0usize;
    for (index, ch) in text.char_indices() {
        if digits < 3 && ch.is_ascii_digit() {
            digits += 1;
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    let rest = &text[end..];
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let item = rest.trim();
    if item.is_empty() {
        return None;
    }
    text[..end].parse().ok().map(|number| (number, item))
}

fn marker_number(marker: &str) -> Option<u32> {
    let digits = marker.trim_end_matches(['.', ')']);
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn flush_group(
    cur: &[&TextLine],
    body: f64,
    page_width: f64,
    content_left: f64,
    toc: bool,
    blocks: &mut Vec<Block>,
) {
    if cur.is_empty() {
        return;
    }
    let mut text = String::new();
    let mut prev_piece: Option<String> = None;
    for line in cur {
        let piece = normalize_ws(&line.text);
        if piece.is_empty() {
            continue;
        }
        if let Some(prev) = prev_piece.as_deref() {
            if ends_with_continuation_hyphen(prev) {
                // Soft Latin hyphenation joins the word directly; Cyrillic
                // compounds keep the hyphen (still without a space).
                if dehyphenate_line_break(prev, &piece)
                    && text.chars().last().is_some_and(is_continuation_hyphen)
                {
                    text.pop();
                }
            } else {
                text.push(' ');
            }
        }
        text.push_str(&piece);
        prev_piece = Some(piece);
    }
    let mut sizes: Vec<f64> = cur.iter().map(|line| line.font_size).collect();
    let size = median(&mut sizes);
    let bold = cur.iter().all(|line| line_all_bold(line));

    let mut marker = String::new();
    let mut marked = match_list_marker(&text);
    if marked.is_none() {
        if let Some(previous) = blocks.last() {
            if previous.kind == BlockKind::Bullet && !previous.marker.is_empty() {
                if let (Some((number, item)), Some(prev_number)) = (
                    parse_missing_dot_entry(&text),
                    marker_number(&previous.marker),
                ) {
                    if prev_number + 1 == number
                        && x0(cur[0]) > content_left + 6.0_f64.max(size * 0.5)
                    {
                        marked = Some((format!("{number}."), item.to_string()));
                    }
                }
            }
        }
    }

    let mut kind;
    let mut level: u8;
    let mut out_text = text.clone();
    if size >= body * HEADING_RATIO {
        let ratio = size / body;
        kind = BlockKind::Heading;
        level = if ratio >= 1.55 {
            1
        } else if ratio >= 1.32 {
            2
        } else {
            3
        };
    } else if let Some((found_marker, item)) = marked {
        let numbered = found_marker
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_digit());
        let numbered_bold_heading = bold
            && cur.len() == 1
            && numbered
            && text.chars().count() <= 80
            && !ends_with_any(text.trim(), &[';', '.', ',', ':']);
        if numbered_bold_heading {
            kind = BlockKind::Heading;
            level = 3;
            out_text = text.clone();
        } else {
            marker = found_marker;
            out_text = item;
            kind = BlockKind::Bullet;
            level = 0;
        }
    } else if size < body * 0.9 && out_text.chars().count() < 80 && is_caption_prefix(&out_text) {
        kind = BlockKind::Caption;
        level = 0;
    } else {
        kind = BlockKind::Paragraph;
        level = 0;
    }
    if bold
        && kind == BlockKind::Paragraph
        && !is_metadata_line(&out_text)
        && out_text.chars().count() < 140
        && !ends_with_any(&out_text, &['.', '-', '\u{2013}', '\u{2014}'])
    {
        kind = BlockKind::Heading;
        level = 3;
    }
    if kind == BlockKind::Heading {
        level = heading_level(&out_text, level);
    }

    let mut align = block_alignment(cur, page_width);
    if kind == BlockKind::Bullet && cur.len() == 1 {
        align = "left";
    }
    let mut first_line_indent = 0.0;
    if kind == BlockKind::Paragraph && cur.len() >= 2 && matches!(align, "justify" | "left") {
        first_line_indent = compute_first_line_indent(cur, size);
    }
    if toc {
        kind = BlockKind::Paragraph;
        level = 0;
        marker.clear();
        align = "left";
        first_line_indent = compute_first_line_indent(cur, size);
    }

    let mut fonts: Vec<(String, usize)> = Vec::new();
    for line in cur {
        record(&mut fonts, &line.font_name, 1);
    }
    let font_name = dominant(&fonts);
    let mut colors: Vec<(String, usize)> = Vec::new();
    for line in cur {
        if line.runs.is_empty() {
            record(&mut colors, &line.color, line.text.chars().count());
        } else {
            for run in &line.runs {
                record(&mut colors, &run.color, run.text.chars().count());
            }
        }
    }
    let color = dominant(&colors);
    let total_chars = 1.max(
        cur.iter()
            .map(|line| line.text.chars().count())
            .sum::<usize>(),
    );
    let italic_chars: usize = cur
        .iter()
        .filter(|line| line.italic)
        .map(|line| line.text.chars().count())
        .sum();
    let italic = italic_chars as f64 > total_chars as f64 / 2.0;

    let min_x = cur
        .iter()
        .map(|line| x0(line))
        .fold(f64::INFINITY, f64::min);
    let max_x = cur
        .iter()
        .map(|line| x1(line))
        .fold(f64::NEG_INFINITY, f64::max);
    let bbox = [min_x, top(cur[0]), max_x, bottom(cur[cur.len() - 1])];
    let bullet_prefix = if kind == BlockKind::Bullet {
        text.strip_suffix(out_text.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    let mut runs = glue_runs(cur);
    if kind == BlockKind::Bullet && !bullet_prefix.is_empty() {
        strip_bullet_prefix_from_runs(&mut runs, &bullet_prefix);
    }

    blocks.push(Block {
        kind,
        text: out_text,
        bbox,
        level,
        font_size: round1(size),
        bold,
        marker,
        font_name,
        italic,
        color,
        align: align.to_string(),
        lines: cur.iter().map(|line| (*line).clone()).collect(),
        runs,
        first_line_indent,
        ..Default::default()
    });
}

fn starts_new_paragraph(
    group: &[&TextLine],
    line: &TextLine,
    content_left: f64,
    page_width: f64,
) -> bool {
    let Some(&last) = group.last() else {
        return false;
    };
    if page_width <= 0.0 {
        return false;
    }
    if is_metadata_line(last.text.trim()) {
        return true;
    }
    let align = block_alignment(group, page_width);
    if matches!(align, "center" | "right") {
        return false;
    }
    let indent_limit = 6.0_f64.max(line.font_size * 0.5);
    if group.len() >= 2 {
        let mut lefts: Vec<f64> = group[1..].iter().map(|ln| x0(ln)).collect();
        let base = median(&mut lefts);
        if x0(line) > base + indent_limit {
            return true;
        }
    }
    // A new indented paragraph normally follows sentence punctuation. When an
    // inline formula/image was removed at the end of the previous line, that
    // line can end mid-sentence even though it is clearly a short final line;
    // treat a short previous line the same way so the indented capital line
    // starts a new block.
    let prev_ends_paragraph =
        ends_with_any(last.text.trim(), &['.', '!', '?', '…']) || x1(last) < page_width * 0.6;
    prev_ends_paragraph
        && x0(line) > content_left + indent_limit
        && x0(line) <= content_left + 30.0_f64.max(page_width * 0.10)
        && line.text.chars().next().is_some_and(char::is_uppercase)
}

fn can_append(group: &[&TextLine], line: &TextLine, content_left: f64, page_width: f64) -> bool {
    let Some(&prev) = group.last() else {
        return false;
    };
    if top(line) - top(prev) <= 0.5_f64.max(prev.font_size.min(line.font_size) * 0.4) {
        return false;
    }
    let max_size = prev.font_size.max(line.font_size);
    let gap = top(line) - bottom(prev);
    if gap > max_size * MAX_GROUP_GAP || top(line) - top(prev) > max_size * MAX_TOP_PITCH {
        return false;
    }
    let overlap = x1(line).min(x1(prev)) - x0(line).max(x0(prev));
    let narrower = 1.0_f64.max((x1(line) - x0(line)).min(x1(prev) - x0(prev)));
    let prev_indented = x0(prev) > content_left + 6.0_f64.max(prev.font_size * 0.5);
    let line_at_margin = (x0(line) - content_left).abs() <= 3.0_f64.max(line.font_size * 0.25);
    // A first-line indent is at most 30 pt or 10% of the page width; a line
    // starting further right belongs to another column, not to an indented
    // paragraph, so it must not absorb a continuation line at the left margin.
    let prev_may_be_indent = x0(prev) <= content_left + 30.0_f64.max(page_width * 0.10);
    if overlap < GROUP_OVERLAP * narrower
        && !(prev_indented && prev_may_be_indent && line_at_margin)
    {
        return false;
    }
    if (line.font_size - prev.font_size).abs() > GROUP_SIZE_TOLERANCE {
        return false;
    }
    let hyphen_continuation = ends_with_continuation_hyphen(prev.text.trim_end());
    if line_all_bold(line) != line_all_bold(prev) && !hyphen_continuation {
        return false;
    }
    if is_metadata_line(line.text.trim()) {
        return false;
    }
    if page_width > 0.0 {
        let prev_hint = line_alignment_hint(prev, page_width);
        let line_hint = line_alignment_hint(line, page_width);
        if prev_hint != line_hint && (!prev_hint.is_empty() || !line_hint.is_empty()) {
            return false;
        }
    }
    let group_is_bullet = group.first().is_some_and(|first| is_bullet(&first.text));
    if group_is_bullet && !is_bullet(&line.text) && x0(line) < x0(prev) - 3.0 {
        // Continuation lines of a bullet item align with its indented body;
        // a line returning to the left margin starts the next paragraph.
        return false;
    }
    if is_bullet(&line.text) {
        let prev_tail = prev.text.trim_end();
        if !prev_tail.ends_with('№') && !prev_tail.ends_with("No") && !prev_tail.ends_with('N') {
            return false;
        }
    }
    if prev.text.ends_with('!') || prev.text.ends_with('?') {
        return false;
    }
    if starts_new_paragraph(group, line, content_left, page_width) {
        return false;
    }
    true
}

fn classify_refs_with_body(lines: &[&TextLine], body: f64, page_width: f64) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let content_left = lines
        .iter()
        .map(|line| x0(line))
        .fold(f64::INFINITY, f64::min);
    let content_left = if content_left.is_finite() {
        content_left
    } else {
        0.0
    };

    let leader_lines = lines
        .iter()
        .filter(|line| has_toc_leader(&line.text))
        .count();
    if leader_lines >= 3 {
        let merged_lines = merge_toc_row_fragments(lines);
        let lines: Vec<&TextLine> = merged_lines.iter().collect();
        let mut groups: Vec<(Vec<&TextLine>, bool)> = Vec::new();
        let mut current: Vec<&TextLine> = Vec::new();
        for line in lines {
            let stripped = line.text.trim();
            let upper = stripped.to_uppercase();
            let standalone_heading =
                HEADING_ONE_WORDS.contains(&upper.as_str()) && !has_toc_leader(stripped);
            if standalone_heading {
                if !current.is_empty() {
                    groups.push((std::mem::take(&mut current), true));
                }
                groups.push((vec![line], false));
                continue;
            }
            if current
                .last()
                .is_some_and(|last| is_toc_entry_end(last.text.trim()))
            {
                groups.push((std::mem::take(&mut current), true));
            }
            current.push(line);
        }
        if !current.is_empty() {
            groups.push((current, true));
        }
        for (group, is_toc) in groups {
            flush_group(&group, body, page_width, content_left, is_toc, &mut blocks);
        }
        return blocks;
    }

    let mut open_blocks: Vec<Vec<&TextLine>> = Vec::new();
    for &line in lines {
        let mut target: Option<usize> = None;
        for index in (0..open_blocks.len()).rev() {
            if can_append(&open_blocks[index], line, content_left, page_width) {
                target = Some(index);
                break;
            }
        }
        match target {
            Some(index) => open_blocks[index].push(line),
            None => open_blocks.push(vec![line]),
        }
    }
    for group in &open_blocks {
        flush_group(group, body, page_width, content_left, false, &mut blocks);
    }
    blocks
}

/// Group visual lines into logical blocks (`heading`/`paragraph`/`bullet`/
/// `caption`), including TOC leader entries and short bold headings.
///
/// `page_height` is accepted for parity with the planned layout signature;
/// the ported heuristics only depend on `page_width`.
pub fn classify_lines(lines: &[TextLine], page_width: f64, _page_height: f64) -> Vec<Block> {
    let refs: Vec<&TextLine> = lines.iter().collect();
    let body = body_size(lines);
    classify_refs_with_body(&refs, body, page_width)
}

/// True for a line in the top/bottom running-header strip (`EDGE_BAND`).
fn is_edge_line(line: &TextLine, height: f64) -> bool {
    if !height.is_finite() || height <= 0.0 {
        return false;
    }
    let band = height * EDGE_BAND;
    top(line) <= band || bottom(line) >= height - band
}

/// Lowercased, whitespace-collapsed edge text with digit runs replaced by `#`.
fn furniture_key(text: &str) -> String {
    let collapsed = normalize_ws(&text.to_lowercase());
    let mut out = String::with_capacity(collapsed.len());
    let mut in_digits = false;
    for ch in collapsed.chars() {
        if ch.is_numeric() {
            if !in_digits {
                out.push('#');
                in_digits = true;
            }
        } else {
            in_digits = false;
            out.push(ch);
        }
    }
    out
}

fn leading_digit_bytes(text: &str) -> usize {
    let mut end = 0usize;
    for (index, ch) in text.char_indices() {
        if ch.is_ascii_digit() {
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// `PAGE_NUMBER_RE`: optional `page`/`стр.`/`страница`, a number, optional
/// `N / M`, `N of M`, `N из M`. Input is expected to be trimmed.
fn is_page_number(text: &str) -> bool {
    let low = text.to_lowercase();
    let mut rest = low.as_str();
    for prefix in ["page", "страница", "стр.", "стр"] {
        if let Some(after) = rest.strip_prefix(prefix) {
            rest = after;
            break;
        }
    }
    let rest = rest.trim_start();
    let digits = leading_digit_bytes(rest);
    if digits == 0 {
        return false;
    }
    let after = &rest[digits..];
    let trimmed = after.trim_start();
    if let Some(remaining) = trimmed.strip_prefix('/') {
        let second = remaining.trim_start();
        let count = leading_digit_bytes(second);
        return count > 0 && second[count..].is_empty();
    }
    if let Some(remaining) = trimmed
        .strip_prefix("of")
        .or_else(|| trimmed.strip_prefix("из"))
    {
        let second = remaining.trim_start();
        let count = leading_digit_bytes(second);
        return count > 0 && second[count..].is_empty();
    }
    after.is_empty()
}

fn has_only_short_digit_runs(text: &str) -> bool {
    let mut run = 0usize;
    let mut seen = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            run += 1;
            seen = true;
            if run > 3 {
                return false;
            }
        } else {
            run = 0;
        }
    }
    seen
}

fn is_page_furniture_number(line: &TextLine, height: f64) -> bool {
    if !height.is_finite() || height <= 0.0 {
        return false;
    }
    let stripped = line.text.trim();
    let near_page_edge = top(line) <= height * 0.12 || bottom(line) >= height * 0.88;
    near_page_edge && is_page_number(stripped) && has_only_short_digit_runs(stripped)
}

/// Split running headers/footers and page numbers out of page lines.
///
/// Port of `ingest.py::_strip_furniture`: edge-band lines whose normalized
/// key (digits → `#`, lowercase, collapsed whitespace) appears on at least two
/// pages are removed, as are page numbers near the top/bottom 12%/88% edge.
/// Removed lines are classified into footer blocks (left-aligned, without
/// heading levels) in their original order.
pub fn separate_furniture(
    pages_lines: Vec<Vec<TextLine>>,
    page_heights: &[f64],
) -> (Vec<Vec<TextLine>>, Vec<Vec<Block>>) {
    let mut key_pages: HashMap<String, HashSet<usize>> = HashMap::new();
    for (index, lines) in pages_lines.iter().enumerate() {
        let height = page_heights.get(index).copied().unwrap_or(0.0);
        for line in lines {
            if is_edge_line(line, height) {
                key_pages
                    .entry(furniture_key(&line.text))
                    .or_default()
                    .insert(index);
            }
        }
    }

    let mut cleaned: Vec<Vec<TextLine>> = Vec::with_capacity(pages_lines.len());
    let mut furniture: Vec<Vec<Block>> = Vec::with_capacity(pages_lines.len());
    for (index, lines) in pages_lines.into_iter().enumerate() {
        let height = page_heights.get(index).copied().unwrap_or(0.0);
        let mut kept: Vec<TextLine> = Vec::new();
        let mut dropped: Vec<TextLine> = Vec::new();
        for line in lines {
            if is_page_furniture_number(&line, height) {
                dropped.push(line);
                continue;
            }
            if is_edge_line(&line, height) {
                let key = furniture_key(&line.text);
                if key_pages.get(&key).is_some_and(|pages| pages.len() >= 2) {
                    dropped.push(line);
                    continue;
                }
            }
            kept.push(line);
        }
        let body = body_size(&kept);
        let refs: Vec<&TextLine> = dropped.iter().collect();
        let mut blocks = classify_refs_with_body(&refs, body, 0.0);
        for block in &mut blocks {
            block.kind = BlockKind::Footer;
            block.align = "left".to_string();
            block.level = 0;
        }
        cleaned.push(kept);
        furniture.push(blocks);
    }
    (cleaned, furniture)
}
