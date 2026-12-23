//! Column detection and reading-order sorting.
//!
//! Ports PdfToAll `convert.py::_detect_column_count` to `TextLine` input:
//! words are projected onto 100 x-bins across the page width, runs above 25%
//! of the peak are column candidates, runs narrower than 3 bins, with fewer
//! than 5 words or fewer than 30% of the largest run's words are discarded.
//! Because `TextLine` carries only the union bbox, word positions inside a
//! line are distributed proportionally by character count.
//!
//! `reading_order` infers columns from block geometry (the signature has no
//! lines), treats full-width blocks as band splitters and reads each band
//! column by column, top to bottom.

use std::cmp::Ordering;

use unidoc_model::{Block, BlockKind, TextLine};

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
fn detect_block_columns(blocks: &[Block], page_width: f64) -> Vec<(f64, f64)> {
    let wide_limit = FULL_WIDTH_RATIO * page_width;
    let mut occupancy = vec![0usize; BINS];
    let mut centers = Vec::new();
    for block in blocks {
        if matches!(block.kind, BlockKind::Table | BlockKind::Image) {
            continue;
        }
        let [x0, _top, x1, _bottom] = block.bbox;
        if !x0.is_finite() || !x1.is_finite() {
            continue;
        }
        let width = x1 - x0;
        if width <= 0.0 || width >= wide_limit {
            continue;
        }
        let start_bin = bin_index(x0, page_width);
        let end_bin = bin_index(x1, page_width).max(start_bin);
        for slot in &mut occupancy[start_bin..=end_bin] {
            *slot += 1;
        }
        centers.push((x0 + x1) / 2.0);
    }

    let mut runs = Vec::new();
    for (start_bin, end_bin) in runs_from_occupancy(&occupancy) {
        if end_bin - start_bin + 1 < MIN_RUN_BINS {
            continue;
        }
        let has_center = centers.iter().any(|&center| {
            let position = center / page_width * BINS as f64;
            position >= start_bin as f64 && position <= end_bin as f64
        });
        if has_center {
            runs.push(ColumnRun {
                start_bin,
                end_bin,
                words: 0,
            });
        }
    }
    if runs.len() < 2 {
        return Vec::new();
    }
    runs.iter().map(|run| run_range(run, page_width)).collect()
}

fn spans_multiple_columns(block: &Block, column_centers: &[f64]) -> bool {
    let [x0, _top, x1, _bottom] = block.bbox;
    if !x0.is_finite() || !x1.is_finite() {
        return false;
    }
    column_centers
        .iter()
        .filter(|&&center| center >= x0 && center <= x1)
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
/// Full-width blocks (width >= 72% of the page, or blocks whose bbox covers
/// the centers of 2+ detected columns) split the page into horizontal bands
/// and keep their vertical place between bands. Inside each band blocks are
/// sorted column by column, top to bottom; blocks not attributable to a
/// column follow the column groups sorted by `(top, x0)`. Single-column pages
/// keep the original relative order of blocks with equal `(top, x0)`.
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
    let column_centers: Vec<f64> = columns
        .iter()
        .map(|&(start, end)| (start + end) / 2.0)
        .collect();
    let wide_limit = FULL_WIDTH_RATIO * page_width;

    struct Meta {
        splitter: bool,
        column: Option<usize>,
        center_y: f64,
    }
    let metas: Vec<Meta> = blocks
        .iter()
        .map(|block| {
            let [x0, top, x1, bottom] = block.bbox;
            let valid = [x0, top, x1, bottom].iter().all(|v| v.is_finite());
            let width = if valid { (x1 - x0).max(0.0) } else { 0.0 };
            let splitter =
                valid && (width >= wide_limit || spans_multiple_columns(block, &column_centers));
            let column = if splitter {
                None
            } else {
                column_of(block, &columns)
            };
            let center_y = if valid { (top + bottom) / 2.0 } else { top };
            Meta {
                splitter,
                column,
                center_y,
            }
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
            .then_with(|| a.cmp(&b))
    });

    let mut bands: Vec<Vec<usize>> = vec![Vec::new(); splitters.len() + 1];
    for (index, meta) in metas.iter().enumerate() {
        if meta.splitter {
            continue;
        }
        let band = splitters
            .iter()
            .filter(|&&splitter| {
                let [_, top, _, bottom] = blocks[splitter].bbox;
                meta.center_y > (top + bottom) / 2.0
            })
            .count();
        bands[band].push(index);
    }

    let mut order = Vec::with_capacity(blocks.len());
    for (band_index, band) in bands.iter().enumerate() {
        for column in 0..columns.len() {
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
