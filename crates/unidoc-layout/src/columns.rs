//! Column detection and reading-order sorting.
//!
//! Ports PdfToAll `convert.py::_detect_column_count` to `TextLine` input:
//! words are projected onto 100 x-bins across the page width, runs above 25%
//! of the peak are column candidates, runs narrower than 3 bins, with fewer
//! than 5 words or fewer than 30% of the largest run's words are discarded.
//! Because `TextLine` carries only the union bbox, word positions inside a
//! line are distributed proportionally by character count.
//!
//! `reading_order` infers columns from the horizontal coverage of block text
//! lines, treats blocks crossing a gutter (titles, full-width figures/tables)
//! as band splitters and reads each band column by column, top to bottom.

use std::cmp::Ordering;

use unidoc_model::{Block, BlockKind, TextLine};

use crate::lines::find_column_gutters;

/// Occupancy profile resolution: 1 bin = 1% of the page width.
const BINS: usize = 100;
/// A bin is occupied when its value reaches this share of the profile peak.
const PEAK_RATIO: f64 = 0.25;
/// Minimum width of a column run in bins.
const MIN_RUN_BINS: usize = 3;
/// Minimum number of words a column must contain.
const MIN_COLUMN_WORDS: usize = 5;
/// Columns with fewer words than this share of the largest column are noise.
const MIN_COLUMN_SHARE: f64 = 0.30;
/// A block at least this wide (fraction of the page) is full-width.
const FULL_WIDTH_RATIO: f64 = 0.72;
/// Narrowest strip accepted as a column between two gutters.
const MIN_COLUMN_WIDTH: f64 = 24.0;

#[derive(Debug, Clone, Copy)]
struct ColumnRun {
    start_bin: usize,
    end_bin: usize,
    words: usize,
}

fn bin_index(x: f64, page_width: f64) -> usize {
    let raw = (x / page_width * BINS as f64).floor();
    if !raw.is_finite() {
        return 0;
    }
    raw.clamp(0.0, (BINS - 1) as f64) as usize
}

/// Horizontal positions of the words in `line`, distributed proportionally
/// by word length across the line bbox.
///
/// `TextLine` stores only the union bbox, so the split is an approximation:
/// words tile the whole line with widths proportional to their character
/// counts (no extra gap for spaces). This keeps the occupancy profile dense
/// for equal-length synthetic lines and still places each column's words
/// inside its own line bbox, which is what the corpus fixtures need.
fn word_positions(line: &TextLine, page_width: f64) -> Vec<(f64, f64)> {
    let [x0, _top, x1, _bottom] = line.bbox;
    if !x0.is_finite() || !x1.is_finite() || !page_width.is_finite() || page_width <= 0.0 {
        return Vec::new();
    }
    if x1 <= x0 {
        return Vec::new();
    }
    let words: Vec<&str> = line.text.split_whitespace().collect();
    let total_chars: usize = words.iter().map(|word| word.chars().count()).sum();
    if total_chars == 0 {
        return Vec::new();
    }
    let scale = (x1 - x0) / total_chars as f64;
    let mut cursor = x0;
    let mut positions = Vec::with_capacity(words.len());
    for word in words {
        let next = cursor + scale * word.chars().count() as f64;
        positions.push((cursor, next));
        cursor = next;
    }
    positions
}

fn runs_from_occupancy(occupancy: &[usize]) -> Vec<(usize, usize)> {
    let peak = occupancy.iter().copied().max().unwrap_or(0);
    if peak == 0 {
        return Vec::new();
    }
    let threshold = PEAK_RATIO * peak as f64;
    let mut runs = Vec::new();
    let mut start: Option<usize> = None;
    for position in 0..=BINS {
        let value = occupancy.get(position).copied().unwrap_or(0) as f64;
        if value >= threshold {
            if start.is_none() {
                start = Some(position);
            }
        } else if let Some(begin) = start.take() {
            runs.push((begin, position - 1));
        }
    }
    runs
}

fn column_profile(lines: &[TextLine], page_width: f64) -> Vec<ColumnRun> {
    if !(page_width.is_finite() && page_width > 0.0) {
        return Vec::new();
    }
    let mut occupancy = vec![0usize; BINS];
    let mut centers = Vec::new();
    for line in lines {
        for (x0, x1) in word_positions(line, page_width) {
            let start_bin = bin_index(x0, page_width);
            let end_bin = bin_index(x1, page_width).max(start_bin);
            for slot in &mut occupancy[start_bin..=end_bin] {
                *slot += 1;
            }
            centers.push((x0 + x1) / 2.0);
        }
    }

    let mut candidates = Vec::new();
    for (start_bin, end_bin) in runs_from_occupancy(&occupancy) {
        if end_bin - start_bin + 1 < MIN_RUN_BINS {
            continue;
        }
        let words = centers
            .iter()
            .filter(|&&center| {
                let position = center / page_width * BINS as f64;
                position >= start_bin as f64 && position <= end_bin as f64
            })
            .count();
        if words >= MIN_COLUMN_WORDS {
            candidates.push(ColumnRun {
                start_bin,
                end_bin,
                words,
            });
        }
    }
    if candidates.len() < 2 {
        return Vec::new();
    }
    let largest = candidates.iter().map(|run| run.words).max().unwrap_or(0);
    let kept: Vec<ColumnRun> = candidates
        .into_iter()
        .filter(|run| run.words as f64 >= MIN_COLUMN_SHARE * largest as f64)
        .collect();
    if kept.len() < 2 {
        Vec::new()
    } else {
        kept
    }
}

fn run_range(run: &ColumnRun, page_width: f64) -> (f64, f64) {
    let start = run.start_bin as f64 / BINS as f64 * page_width;
    let end = (run.end_bin + 1) as f64 / BINS as f64 * page_width;
    (start, end)
}

/// Count text columns in the page lines (always at least 1).
///
/// Mirrors `convert.py::_detect_column_count` on the lines passed in: the
/// caller decides which lines form the page body. A page (or set of lines)
/// with no clear column split returns `1`.
pub fn detect_column_count(lines: &[TextLine], page_width: f64) -> usize {
    column_profile(lines, page_width).len().max(1)
}

/// Horizontal ranges `(x0, x1)` in PDF points of the detected columns.
///
/// Returns an empty vector when the lines do not form 2+ real columns
/// (single-column pages, empty input, invalid width).
pub fn column_ranges(lines: &[TextLine], page_width: f64) -> Vec<(f64, f64)> {
    column_profile(lines, page_width)
        .iter()
        .map(|run| run_range(run, page_width))
        .collect()
}

/// Infer column x-ranges from block geometry for `reading_order`.
///
/// Uses the same 100-bin occupancy profile as the line-based detector, but
/// each block contributes its own horizontal span and a run only needs one
/// block center (a column can consist of a single block in synthetic pages).
/// Tables and images are left out of the profile: they often span the gutter
/// between text columns and are attributed (or treated as splitters) later.
/// Infer column x-ranges from horizontal line coverage.
///
/// Every text line (or a block's bbox when it carries no line geometry) adds
/// one to the 1pt bins it spans. Columns fill their bins densely; a column
/// gutter is a persistent low-coverage valley between them, even when one
/// column only holds a figure caption. Tables and images are left out of the
/// profile because they often span the gutter and are handled as splitters.
fn detect_block_columns(blocks: &[Block], page_width: f64) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = Vec::new();
    for block in blocks {
        if matches!(block.kind, BlockKind::Table | BlockKind::Image) {
            continue;
        }
        let mut added_line = false;
        for line in &block.lines {
            let [x0, _top, x1, _bottom] = line.bbox;
            if x0.is_finite() && x1.is_finite() && x1 > x0 {
                spans.push((x0.clamp(0.0, page_width), x1.clamp(0.0, page_width)));
                added_line = true;
            }
        }
        if added_line {
            continue;
        }
        let [x0, _top, x1, _bottom] = block.bbox;
        if x0.is_finite() && x1.is_finite() && x1 > x0 {
            spans.push((x0.clamp(0.0, page_width), x1.clamp(0.0, page_width)));
        }
    }
    if spans.len() < 2 {
        return Vec::new();
    }
    let min_x = spans
        .iter()
        .map(|span| span.0)
        .fold(f64::INFINITY, f64::min);
    let max_x = spans
        .iter()
        .map(|span| span.1)
        .fold(f64::NEG_INFINITY, f64::max);
    if !min_x.is_finite() || !max_x.is_finite() || max_x - min_x < 20.0 {
        return Vec::new();
    }
    let start = min_x.floor() as i64;
    let end = max_x.ceil() as i64;
    let bin_count = (end - start).max(1) as usize;
    let mut coverage = vec![0usize; bin_count];
    for &(x0, x1) in &spans {
        let b0 = ((x0.floor() as i64) - start).clamp(0, bin_count as i64 - 1) as usize;
        let b1 = ((x1.ceil() as i64) - start).clamp(0, bin_count as i64 - 1) as usize;
        for slot in &mut coverage[b0..=b1] {
            *slot += 1;
        }
    }
    let gutters = find_column_gutters(&coverage);
    if gutters.is_empty() {
        return Vec::new();
    }
    let mut columns = Vec::new();
    let mut left = start as f64;
    for (g0, g1) in gutters {
        columns.push((left, start as f64 + g0 as f64));
        left = start as f64 + g1 as f64;
    }
    columns.push((left, end as f64));
    columns
        .into_iter()
        .filter(|&(a, b)| b - a >= MIN_COLUMN_WIDTH)
        .collect()
}

/// True when a block crosses the gutter between two or more columns by a
/// meaningful share of its width (titles, full-width tables/figures, centered
/// author blocks). A small tail spilling into the gutter still belongs to its
/// own column.
fn spans_multiple_columns(block: &Block, columns: &[(f64, f64)], page_width: f64) -> bool {
    let [x0, _top, x1, _bottom] = block.bbox;
    if !x0.is_finite() || !x1.is_finite() {
        return false;
    }
    let width = x1 - x0;
    if width <= 0.0 {
        return false;
    }
    if width >= FULL_WIDTH_RATIO * page_width {
        return true;
    }
    let threshold = (0.12 * width).max(4.0);
    columns
        .iter()
        .filter(|&&(start, end)| {
            let overlap = x1.min(end) - x0.max(start);
            overlap >= threshold
        })
        .count()
        >= 2
}

fn column_of(block: &Block, columns: &[(f64, f64)]) -> Option<usize> {
    let [x0, _top, x1, _bottom] = block.bbox;
    if !x0.is_finite() || !x1.is_finite() {
        return None;
    }
    let center = (x0 + x1) / 2.0;
    if let Some(index) = columns
        .iter()
        .position(|&(start, end)| center >= start && center <= end)
    {
        return Some(index);
    }
    // Block centered in a gutter (indented heading, tight bbox): fall back to
    // the column with the widest horizontal overlap.
    let mut best: Option<(usize, f64)> = None;
    for (index, &(start, end)) in columns.iter().enumerate() {
        let overlap = x1.min(end) - x0.max(start);
        if overlap > 0.0 && best.is_none_or(|(_, best_overlap)| overlap > best_overlap) {
            best = Some((index, overlap));
        }
    }
    best.map(|(index, _)| index)
}

fn compare_top_x0(a: &Block, b: &Block) -> Ordering {
    a.bbox[1]
        .total_cmp(&b.bbox[1])
        .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
}

/// Sort blocks in top-to-bottom reading order for a single-column page.
fn sort_single_column(mut blocks: Vec<Block>) -> Vec<Block> {
    blocks.sort_by(compare_top_x0);
    blocks
}

/// Reorder page blocks into column-major reading order.
///
/// Blocks that cross the gutter between columns (titles, full-width figures,
/// tables, centered author lines) split the page into horizontal bands and
/// keep their vertical place between bands. Inside each band blocks are sorted
/// column by column, top to bottom; blocks not attributable to any column
/// follow the column groups sorted by `(top, x0)`. A block sharing a top edge
/// with a splitter is placed after it, so author lines beside a centered
/// author block stay in the header band. Single-column pages keep their
/// top-to-bottom order.
pub fn reading_order(blocks: Vec<Block>, page_width: f64) -> Vec<Block> {
    if blocks.len() < 2 {
        return blocks;
    }
    if !(page_width.is_finite() && page_width > 0.0) {
        return sort_single_column(blocks);
    }
    let columns = detect_block_columns(&blocks, page_width);
    if columns.len() < 2 {
        return sort_single_column(blocks);
    }

    struct Meta {
        splitter: bool,
        column: Option<usize>,
    }
    let metas: Vec<Meta> = blocks
        .iter()
        .map(|block| {
            let [x0, top, x1, bottom] = block.bbox;
            let valid = [x0, top, x1, bottom].iter().all(|v| v.is_finite());
            let splitter = valid && spans_multiple_columns(block, &columns, page_width);
            let column = if splitter {
                None
            } else {
                column_of(block, &columns)
            };
            Meta { splitter, column }
        })
        .collect();

    let mut splitters: Vec<usize> = metas
        .iter()
        .enumerate()
        .filter_map(|(index, meta)| meta.splitter.then_some(index))
        .collect();
    splitters.sort_by(|&a, &b| {
        blocks[a].bbox[1]
            .total_cmp(&blocks[b].bbox[1])
            .then_with(|| blocks[a].bbox[0].total_cmp(&blocks[b].bbox[0]))
    });

    let mut bands: Vec<Vec<usize>> = vec![Vec::new(); splitters.len() + 1];
    for (index, meta) in metas.iter().enumerate() {
        if meta.splitter {
            continue;
        }
        let top = blocks[index].bbox[1];
        if !top.is_finite() {
            bands[0].push(index);
            continue;
        }
        let band = splitters
            .iter()
            .filter(|&&splitter| blocks[splitter].bbox[1] <= top + 0.5)
            .count();
        bands[band].push(index);
    }

    // Title pages occasionally open with a teaser figure at the top of the
    // right column above the abstract (ResNet, Figure 1). When such a page has
    // a spanning header above both columns and the right column's topmost
    // block is an image starting above the left column's first block, the
    // figure column leads. Normal two-column pages and pages whose columns
    // both start with text stay left-to-right.
    let mut column_order: Vec<usize> = (0..columns.len()).collect();
    if columns.len() == 2 {
        let overlaps_splitter = |block: &Block| {
            splitters.iter().any(|&splitter| {
                let other = &blocks[splitter];
                block.bbox[1] < other.bbox[3] && block.bbox[3] > other.bbox[1]
            })
        };
        let column_top = |column: usize| {
            blocks
                .iter()
                .enumerate()
                .filter(|(index, block)| {
                    !metas[*index].splitter
                        && metas[*index].column == Some(column)
                        && !overlaps_splitter(block)
                })
                .filter_map(|(_, block)| block.bbox[1].is_finite().then_some(block.bbox[1]))
                .fold(f64::INFINITY, f64::min)
        };
        let left_top = column_top(0);
        let right_top = column_top(1);
        let min_column_top = left_top.min(right_top);
        let header_above = min_column_top.is_finite()
            && splitters.iter().any(|&index| {
                let top = blocks[index].bbox[1];
                top.is_finite() && top <= min_column_top + 0.5
            });
        let right_starts_with_image = right_top.is_finite()
            && blocks.iter().enumerate().any(|(index, block)| {
                !metas[index].splitter
                    && metas[index].column == Some(1)
                    && !overlaps_splitter(block)
                    && block.kind == BlockKind::Image
                    && (block.bbox[1] - right_top).abs() <= 1.0
            });
        if header_above && right_starts_with_image && right_top < left_top {
            column_order = vec![1, 0];
        }
    }

    let mut order = Vec::with_capacity(blocks.len());
    for (band_index, band) in bands.iter().enumerate() {
        for &column in &column_order {
            let mut items: Vec<usize> = band
                .iter()
                .copied()
                .filter(|&index| metas[index].column == Some(column))
                .collect();
            items.sort_by(|&a, &b| compare_top_x0(&blocks[a], &blocks[b]));
            order.extend(items);
        }
        let mut loose: Vec<usize> = band
            .iter()
            .copied()
            .filter(|&index| metas[index].column.is_none())
            .collect();
        loose.sort_by(|&a, &b| compare_top_x0(&blocks[a], &blocks[b]));
        order.extend(loose);
        if band_index < splitters.len() {
            order.push(splitters[band_index]);
        }
    }

    let mut slots: Vec<Option<Block>> = blocks.into_iter().map(Some).collect();
    order
        .into_iter()
        .map(|index| slots[index].take().expect("block is emitted once"))
        .collect()
}
