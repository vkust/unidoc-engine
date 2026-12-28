//! Vector tables from PDF path primitives.
//!
//! Port of PdfToAll `ingest.py::_extract_table` and
//! `ocr_layout.py::detect_table_grids` for the vector graphics path: rules
//! (stroked lines, thin rectangles or thin filled strips) are clustered into
//! horizontal/vertical edges, connected components form table grids, missing
//! internal dividers become `colspan`/`rowspan`, and cell text/styles come from
//! the PDF characters inside each cell. White unstroked fills are ignored as
//! both boundaries and backgrounds.

use unidoc_model::{BBox, Block, BlockKind, Table, TableCell, TextLine, TextRun};
use unidoc_types::{GraphicKind, GraphicPrimitive, PdfChar};

use crate::lines::{clean_font_name, is_bold_font, is_italic_font, lines_from_chars};
use crate::point_in_bbox;

/// Edge clustering/snap tolerance in PDF points. Matches pdfplumber's default
/// 3 pt snap/join tolerance: forms often leave a 2-3 pt gap between a caption
/// rule and the boxed digit cells underneath it (W-9 SSN/EIN fields).
const CLUSTER_TOLERANCE: f64 = 1.0;
/// Connectivity tolerance for rules: forms can leave a 2-3 pt gap between a
/// caption rule and the boxed cells below it. Edge coordinates are still
/// clustered tightly so unrelated diagram lines do not snap into grids.
const JOIN_TOLERANCE: f64 = 3.0;
/// Rectangles with a thinner side are rules, not filled boxes.
const THIN_RECT: f64 = 3.0;
/// Minimum length of an axis-aligned line segment worth treating as a rule
/// (plot ticks and tiny polyline fragments are shorter than this).
const MIN_RULE_LENGTH: f64 = 2.0;
/// A candidate grid containing at least this many diagonal/curve primitives
/// inside its box is a figure diagram/plot axis, not a table.
const PLOT_NOISE_LIMIT: usize = 4;
/// Share of a row band/column band a divider must cover to count as present.
const COVERAGE_MIN: f64 = 0.6;
/// Characters within this distance outside a cell still belong to it.
const CELL_PAD: f64 = 1.0;
/// Borderless tables need at least this many aligned rows.
const BORDERLESS_MIN_ROWS: usize = 4;
/// Cells with more words than this are prose, not table cells.
const BORDERLESS_MAX_CELL_WORDS: usize = 5;
/// Borderless columns must be aligned to this tolerance (left or right).
const BORDERLESS_ALIGN_TOLERANCE: f64 = 4.0;
/// Minimum horizontal gap between borderless table cells.
const BORDERLESS_MIN_GAP: f64 = 10.0;
/// Padding around the content extent when building borderless cell boxes.
const BORDERLESS_PAD: f64 = 1.0;

#[derive(Debug, Clone)]
struct Horizontal {
    y: f64,
    x0: f64,
    x1: f64,
    source: usize,
}

#[derive(Debug, Clone)]
struct Vertical {
    x: f64,
    y0: f64,
    y1: f64,
    source: usize,
}

#[derive(Debug, Default)]
struct Component {
    horizontal: Vec<usize>,
    vertical: Vec<usize>,
}

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    fn new(count: usize) -> Self {
        Self {
            parent: (0..count).collect(),
        }
    }

    fn find(&mut self, mut value: usize) -> usize {
        while self.parent[value] != value {
            self.parent[value] = self.parent[self.parent[value]];
            value = self.parent[value];
        }
        value
    }

    fn union(&mut self, a: usize, b: usize) {
        let root_a = self.find(a);
        let root_b = self.find(b);
        if root_a != root_b {
            self.parent[root_b] = root_a;
        }
    }
}

struct Grid {
    col_edges: Vec<f64>,
    row_edges: Vec<f64>,
    /// Horizontal segments per row-edge cluster as merged x intervals.
    row_intervals: Vec<Vec<(f64, f64)>>,
    /// Vertical segments per column-edge cluster as merged y intervals.
    col_intervals: Vec<Vec<(f64, f64)>>,
}

impl Grid {
    fn n_rows(&self) -> usize {
        self.row_edges.len().saturating_sub(1)
    }

    fn n_cols(&self) -> usize {
        self.col_edges.len().saturating_sub(1)
    }

    /// True when the vertical divider `edge` spans most of row band `row`.
    fn vertical_present(&self, row: usize, edge: usize) -> bool {
        if edge == 0 || edge >= self.n_cols() {
            return true;
        }
        self.vertical_edge_present(row, edge)
    }

    /// True when there is an actual vertical rule (or stacked cell edge) on
    /// `edge` covering most of row band `row`, including outer edges. Used to
    /// detect where a form's column structure changes between row groups.
    fn vertical_edge_present(&self, row: usize, edge: usize) -> bool {
        let top = self.row_edges[row];
        let bottom = self.row_edges[row + 1];
        let height = bottom - top;
        if height <= 0.0 {
            return false;
        }
        coverage_in(&self.col_intervals[edge], top, bottom) >= COVERAGE_MIN * height
    }

    /// Fraction of the x range covered by horizontal edge `edge`.
    fn horizontal_coverage(&self, edge: usize, x0: f64, x1: f64) -> f64 {
        let width = x1 - x0;
        if width <= 0.0 {
            return 1.0;
        }
        coverage_in(&self.row_intervals[edge], x0, x1) / width
    }
}

/// Round to 2 decimals (PDF geometry exported in the model).
fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Round to 1 decimal (font sizes exported in the model).
fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn round_bbox(bbox: BBox) -> BBox {
    [
        round2(bbox[0]),
        round2(bbox[1]),
        round2(bbox[2]),
        round2(bbox[3]),
    ]
}

fn normalized_bbox(bbox: BBox) -> Option<BBox> {
    if !bbox.iter().all(|value| value.is_finite()) {
        return None;
    }
    Some([
        bbox[0].min(bbox[2]),
        bbox[1].min(bbox[3]),
        bbox[0].max(bbox[2]),
        bbox[1].max(bbox[3]),
    ])
}

fn parse_hex(color: &str) -> Option<(u8, u8, u8)> {
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let red = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let green = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((red, green, blue))
}

/// Near-white background fill (`>= #F5F5F5` on every channel).
fn is_white_hex(color: &str) -> bool {
    parse_hex(color).is_some_and(|(red, green, blue)| red >= 0xF5 && green >= 0xF5 && blue >= 0xF5)
}

/// Python `statistics.median`; an empty list yields `0.0`.
fn median(mut values: Vec<f64>) -> f64 {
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

/// Most frequent non-empty value; ties keep the first seen value.
fn dominant(values: &[String]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for value in values {
        if value.is_empty() {
            continue;
        }
        if let Some(entry) = counts.iter_mut().find(|(seen, _)| seen == value) {
            entry.1 += 1;
        } else {
            counts.push((value.clone(), 1));
        }
    }
    let mut best = String::new();
    let mut best_count = 0;
    for (value, count) in counts {
        if count > best_count {
            best = value;
            best_count = count;
        }
    }
    best
}

/// Port of `ingest.py::_cluster_edges`.
fn cluster_values(values: &[f64], tolerance: f64) -> Vec<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mut out: Vec<f64> = Vec::new();
    for value in sorted {
        match out.last_mut() {
            Some(last) if value - *last <= tolerance => *last = (*last + value) / 2.0,
            _ => out.push(value),
        }
    }
    out
}

fn nearest_index(centers: &[f64], value: f64) -> usize {
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for (index, center) in centers.iter().enumerate() {
        let distance = (center - value).abs();
        if distance < best_distance {
            best = index;
            best_distance = distance;
        }
    }
    best
}

fn merge_intervals(intervals: &mut Vec<(f64, f64)>) {
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (start, end) in intervals.drain(..) {
        match merged.last_mut() {
            Some(last) if start <= last.1 + 1e-6 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    *intervals = merged;
}

fn coverage_in(intervals: &[(f64, f64)], low: f64, high: f64) -> f64 {
    if high <= low {
        return 0.0;
    }
    let mut total = 0.0;
    for &(start, end) in intervals {
        let left = start.max(low);
        let right = end.min(high);
        if right > left {
            total += right - left;
        }
    }
    total
}

fn has_visible_stroke(primitive: &GraphicPrimitive) -> bool {
    !primitive.stroke_color.is_empty() && !is_white_hex(&primitive.stroke_color)
}

/// Convert primitives into horizontal/vertical rule segments.
fn collect_segments(primitives: &[GraphicPrimitive]) -> (Vec<Horizontal>, Vec<Vertical>) {
    let mut horizontal = Vec::new();
    let mut vertical = Vec::new();

    for (source, prim) in primitives.iter().enumerate() {
        let Some([x0, top, x1, bottom]) = normalized_bbox(prim.bbox) else {
            continue;
        };
        let width = x1 - x0;
        let height = bottom - top;

        match prim.kind {
            GraphicKind::Line => {
                if !has_visible_stroke(prim)
                    || width.max(height) < MIN_RULE_LENGTH
                    || (width <= 0.5 && height <= 0.5)
                {
                    continue;
                }
                if height <= CLUSTER_TOLERANCE && width > height {
                    horizontal.push(Horizontal {
                        y: (top + bottom) / 2.0,
                        x0,
                        x1,
                        source,
                    });
                } else if width <= CLUSTER_TOLERANCE && height > width {
                    vertical.push(Vertical {
                        x: (x0 + x1) / 2.0,
                        y0: top,
                        y1: bottom,
                        source,
                    });
                }
            }
            GraphicKind::Rect => {
                let stroked = has_visible_stroke(prim);
                let filled = !prim.fill_color.is_empty() && !is_white_hex(&prim.fill_color);
                if !stroked {
                    // Chromium/Word-style PDFs paint table rules as filled
                    // strips with no stroke.
                    if !filled {
                        continue;
                    }
                    if height <= THIN_RECT && width > THIN_RECT {
                        horizontal.push(Horizontal {
                            y: (top + bottom) / 2.0,
                            x0,
                            x1,
                            source,
                        });
                    } else if width <= THIN_RECT && height > THIN_RECT {
                        vertical.push(Vertical {
                            x: (x0 + x1) / 2.0,
                            y0: top,
                            y1: bottom,
                            source,
                        });
                    }
                    continue;
                }
                if width.min(height) <= THIN_RECT {
                    if width > THIN_RECT && width >= height {
                        horizontal.push(Horizontal {
                            y: (top + bottom) / 2.0,
                            x0,
                            x1,
                            source,
                        });
                    } else if height > THIN_RECT {
                        vertical.push(Vertical {
                            x: (x0 + x1) / 2.0,
                            y0: top,
                            y1: bottom,
                            source,
                        });
                    }
                    continue;
                }
                horizontal.push(Horizontal {
                    y: top,
                    x0,
                    x1,
                    source,
                });
                horizontal.push(Horizontal {
                    y: bottom,
                    x0,
                    x1,
                    source,
                });
                vertical.push(Vertical {
                    x: x0,
                    y0: top,
                    y1: bottom,
                    source,
                });
                vertical.push(Vertical {
                    x: x1,
                    y0: top,
                    y1: bottom,
                    source,
                });
            }
            GraphicKind::Curve | GraphicKind::Polygon => {}
        }
    }

    (horizontal, vertical)
}

/// Filled rectangles that may become cell backgrounds.
fn collect_fills(primitives: &[GraphicPrimitive]) -> Vec<(BBox, String)> {
    let mut fills = Vec::new();
    for prim in primitives {
        if prim.kind != GraphicKind::Rect {
            continue;
        }
        if prim.fill_color.is_empty() || is_white_hex(&prim.fill_color) {
            continue;
        }
        let Some(bbox) = normalized_bbox(prim.bbox) else {
            continue;
        };
        if bbox[2] <= bbox[0] || bbox[3] <= bbox[1] {
            continue;
        }
        fills.push((bbox, prim.fill_color.clone()));
    }
    fills
}

fn intervals_touch(a0: f64, a1: f64, b0: f64, b1: f64, tolerance: f64) -> bool {
    a0 <= b1 + tolerance && b0 <= a1 + tolerance
}

fn connected_components(horizontal: &[Horizontal], vertical: &[Vertical]) -> Vec<Component> {
    let nh = horizontal.len();
    let mut dsu = DisjointSet::new(nh + vertical.len());

    for i in 0..nh {
        for j in (i + 1)..nh {
            if (horizontal[i].y - horizontal[j].y).abs() <= CLUSTER_TOLERANCE
                && intervals_touch(
                    horizontal[i].x0,
                    horizontal[i].x1,
                    horizontal[j].x0,
                    horizontal[j].x1,
                    CLUSTER_TOLERANCE,
                )
            {
                dsu.union(i, j);
            }
        }
    }
    for i in 0..vertical.len() {
        for j in (i + 1)..vertical.len() {
            if (vertical[i].x - vertical[j].x).abs() <= CLUSTER_TOLERANCE
                && intervals_touch(
                    vertical[i].y0,
                    vertical[i].y1,
                    vertical[j].y0,
                    vertical[j].y1,
                    JOIN_TOLERANCE,
                )
            {
                dsu.union(nh + i, nh + j);
            }
        }
    }
    for (hi, h) in horizontal.iter().enumerate() {
        for (vi, v) in vertical.iter().enumerate() {
            if v.x >= h.x0 - JOIN_TOLERANCE
                && v.x <= h.x1 + JOIN_TOLERANCE
                && h.y >= v.y0 - JOIN_TOLERANCE
                && h.y <= v.y1 + JOIN_TOLERANCE
            {
                dsu.union(hi, nh + vi);
            }
        }
    }

    let mut roots: Vec<usize> = Vec::new();
    let mut components: Vec<Component> = Vec::new();
    for index in 0..nh {
        let root = dsu.find(index);
        let position = match roots.iter().position(|seen| *seen == root) {
            Some(position) => position,
            None => {
                roots.push(root);
                components.push(Component::default());
                components.len() - 1
            }
        };
        components[position].horizontal.push(index);
    }
    for index in 0..vertical.len() {
        let root = dsu.find(nh + index);
        if let Some(position) = roots.iter().position(|seen| *seen == root) {
            components[position].vertical.push(index);
        }
    }
    components
}

/// Build a grid from one connected component, or `None` when it is not a table.
fn grid_from_component(
    component: &Component,
    horizontal: &[Horizontal],
    vertical: &[Vertical],
) -> Option<Grid> {
    if component.horizontal.is_empty() || component.vertical.is_empty() {
        return None;
    }

    // A single stroked rectangle is a frame/box, not a table grid.
    let mut sources: Vec<usize> = component
        .horizontal
        .iter()
        .map(|&index| horizontal[index].source)
        .chain(
            component
                .vertical
                .iter()
                .map(|&index| vertical[index].source),
        )
        .collect();
    sources.sort_unstable();
    sources.dedup();
    if sources.len() <= 1 {
        return None;
    }

    let ys: Vec<f64> = component
        .horizontal
        .iter()
        .map(|&index| horizontal[index].y)
        .collect();
    let xs: Vec<f64> = component
        .vertical
        .iter()
        .map(|&index| vertical[index].x)
        .collect();
    let row_edges = cluster_values(&ys, CLUSTER_TOLERANCE);
    let col_edges = cluster_values(&xs, CLUSTER_TOLERANCE);
    // Double-ruled table borders are sometimes painted as two parallel lines
    // about 1-1.5 pt apart. Left as separate edges they create a hair-thin
    // empty column that shifts merged headers and the row-number band (the
    // "??????? - ????? - ??" profile table). Collapse consecutive column
    // edges closer than any real text-bearing column.
    let col_edges = merge_double_column_edges(col_edges, MIN_COLUMN_EDGE_GAP);
    // A partial-border form grid may only have one internal vertical divider;
    // its outer column boundaries are inferred from the horizontal rules.
    if row_edges.len() < 2 || col_edges.is_empty() {
        return None;
    }

    let mut row_intervals: Vec<Vec<(f64, f64)>> = vec![Vec::new(); row_edges.len()];
    for &index in &component.horizontal {
        let segment = &horizontal[index];
        let cluster = nearest_index(&row_edges, segment.y);
        row_intervals[cluster].push((segment.x0, segment.x1));
    }
    for intervals in &mut row_intervals {
        merge_intervals(intervals);
    }

    let mut col_intervals: Vec<Vec<(f64, f64)>> = vec![Vec::new(); col_edges.len()];
    for &index in &component.vertical {
        let segment = &vertical[index];
        let cluster = nearest_index(&col_edges, segment.x);
        col_intervals[cluster].push((segment.y0, segment.y1));
    }
    for intervals in &mut col_intervals {
        merge_intervals(intervals);
    }

    Some(Grid {
        col_edges,
        row_edges,
        row_intervals,
        col_intervals,
    })
}

/// Drop internal column edges that never separate a cell in any row band.
/// A stray vertical stroke inside a merged header would otherwise make two
/// otherwise identical table fragments look structurally different and block
/// their reconnection.
fn prune_unused_column_edges(mut grid: Grid) -> Grid {
    let n_cols = grid.col_edges.len().saturating_sub(1);
    if n_cols <= 1 || grid.n_rows() == 0 {
        return grid;
    }
    let keep: Vec<usize> = (0..grid.col_edges.len())
        .filter(|&edge| {
            edge == 0
                || edge == n_cols
                || (0..grid.n_rows()).any(|row| grid.vertical_edge_present(row, edge))
        })
        .collect();
    if keep.len() == grid.col_edges.len() {
        return grid;
    }
    grid.col_edges = keep.iter().map(|&edge| grid.col_edges[edge]).collect();
    grid.col_intervals = keep
        .iter()
        .map(|&edge| grid.col_intervals[edge].clone())
        .collect();
    grid
}

/// Column edges closer than this are duplicate strokes of one double border.
const MIN_COLUMN_EDGE_GAP: f64 = 2.0;

fn merge_double_column_edges(values: Vec<f64>, min_gap: f64) -> Vec<f64> {
    let mut merged: Vec<f64> = Vec::new();
    for value in values {
        if let Some(last) = merged.last_mut() {
            if value - *last <= min_gap {
                *last = (*last + value) / 2.0;
                continue;
            }
        }
        merged.push(value);
    }
    merged
}

/// Consecutive row bands that share the same outer vertical borders.
///
/// Horizontal extents of a row band's supporting rules. Sections of a ruled
/// form have genuinely different outer widths (a partial inner rule ends
/// before the shared outer edge), while a normal partial-border table keeps
/// one constant horizontal extent across its rows even when internal vertical
/// dividers disappear for merged cells.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ExtentKey {
    left: f64,
    right: f64,
}

#[derive(Debug, Clone)]
struct RowGroup {
    start: usize,
    end: usize,
    key: Option<ExtentKey>,
    edges: Vec<usize>,
}

fn row_active_edges(grid: &Grid, row: usize) -> Vec<usize> {
    (0..grid.col_edges.len())
        .filter(|&edge| grid.vertical_edge_present(row, edge))
        .collect()
}

fn row_edge_extent(intervals: &[(f64, f64)]) -> Option<(f64, f64)> {
    let first = intervals.first()?;
    let last = intervals.last()?;
    Some((first.0, last.1))
}

fn vertical_span_coverage(intervals: &[(f64, f64)], top: f64, bottom: f64) -> f64 {
    intervals
        .iter()
        .map(|&(start, end)| (end.min(bottom) - start.max(top)).max(0.0))
        .sum()
}

/// Number of table sides (left/right) drawn as a continuous explicit outer
/// vertical rule that matches the horizontal-rule extents. A closed table has
/// two; a booktabs/partial-border table with only horizontal outer rules has
/// zero; the W-9 form grid has one (a full-height left border with an open
/// right edge).
fn outer_vertical_borders(grid: &Grid) -> usize {
    let Some(top) = grid.row_edges.first().copied() else {
        return 0;
    };
    let bottom = grid.row_edges.last().copied().unwrap_or(top);
    let span = bottom - top;
    if !(span.is_finite() && span > 0.0) {
        return 0;
    }
    let extents: Vec<(f64, f64)> = grid
        .row_intervals
        .iter()
        .filter_map(|intervals| row_edge_extent(intervals))
        .collect();
    if extents.len() < 2 {
        return 0;
    }
    let mut left_outer = false;
    let mut right_outer = false;
    for (edge, intervals) in grid.col_intervals.iter().enumerate() {
        if vertical_span_coverage(intervals, top, bottom) < COVERAGE_MIN * span {
            continue;
        }
        let x = grid.col_edges[edge];
        let left_support = extents
            .iter()
            .filter(|(extent_left, _)| (extent_left - x).abs() <= CLUSTER_TOLERANCE)
            .count();
        let right_support = extents
            .iter()
            .filter(|(_, extent_right)| (extent_right - x).abs() <= CLUSTER_TOLERANCE)
            .count();
        if left_support >= 2 {
            left_outer = true;
        }
        if right_support >= 2 {
            right_outer = true;
        }
    }
    usize::from(left_outer) + usize::from(right_outer)
}

fn extents_match(a: Option<ExtentKey>, b: Option<ExtentKey>) -> bool {
    match (a, b) {
        // Form sections share their outer vertical border and change width
        // on the open side (right endpoint). A rowspan cell in the first
        // column makes internal horizontal rules start further right without
        // changing the table extent; comparing only the open-side endpoint
        // keeps such a table together.
        (Some(a), Some(b)) => (a.right - b.right).abs() <= CLUSTER_TOLERANCE,
        (None, None) => true,
        _ => false,
    }
}

fn band_extent_key(grid: &Grid, row: usize) -> Option<ExtentKey> {
    let (top_left, top_right) = row_edge_extent(grid.row_intervals.get(row)?)?;
    let (bottom_left, bottom_right) = row_edge_extent(grid.row_intervals.get(row + 1)?)?;
    let left = top_left.max(bottom_left);
    let right = top_right.min(bottom_right);
    if right > left {
        Some(ExtentKey { left, right })
    } else {
        Some(ExtentKey {
            left: top_left,
            right: top_right,
        })
    }
}

fn split_row_groups(grid: &Grid) -> Vec<RowGroup> {
    let row_count = grid.n_rows();
    if row_count == 0 {
        return Vec::new();
    }
    // Ordinary tables (closed outer frame or horizontal-rule-only outer
    // borders) have merged cells whose internal dividers come and go; they
    // must stay one table. Only a partially open form with a single outer
    // vertical border is eligible for form-section splitting, and only when
    // the supporting horizontal rules change their outer width between rows.
    let allow_sections = outer_vertical_borders(grid) == 1;
    let mut groups: Vec<RowGroup> = Vec::new();
    for row in 0..row_count {
        let active = row_active_edges(grid, row);
        let key = if allow_sections {
            band_extent_key(grid, row)
        } else {
            None
        };
        if let Some(last) = groups.last_mut() {
            if !allow_sections || extents_match(last.key, key) {
                last.end = row;
                for edge in active {
                    if !last.edges.contains(&edge) {
                        last.edges.push(edge);
                    }
                }
                continue;
            }
        }
        groups.push(RowGroup {
            start: row,
            end: row,
            key,
            edges: active,
        });
    }

    // A truly trailing single row whose dividers are a subset of the previous
    // group is a full-width merged continuation row (e.g. W-9 line 7 below the
    // two-column address fields), not a separate one-cell table.
    if groups.len() >= 2 {
        let last_index = groups.len() - 1;
        let is_subset = {
            let last = &groups[last_index];
            let previous = &groups[last_index - 1];
            last.start == last.end && last.edges.iter().all(|edge| previous.edges.contains(edge))
        };
        if is_subset {
            let last = groups.pop().expect("groups has at least two entries");
            groups[last_index - 1].end = last.end;
        }
    }
    groups
}

/// Extreme x coordinates supported by horizontal-rule segment endpoints on
/// enough row levels of the group. Partial-border tables draw horizontal rules
/// (often split at dividers) without outer vertical strokes; their outer
/// column boundaries are the leftmost/rightmost recurring endpoints. Requiring
/// support on at least two row levels and 60% of the group's boundary rules
/// ignores stray underlines/plot axes while keeping partial-border tables.
fn implicit_outer_boundaries(
    component: &Component,
    horizontal: &[Horizontal],
    full_row_edges: &[f64],
    start_row: usize,
    end_row: usize,
) -> (Option<f64>, Option<f64>) {
    let boundary_rows = end_row.saturating_sub(start_row) + 1;
    let mut points: Vec<(f64, usize)> = Vec::new();
    for &index in &component.horizontal {
        let segment = &horizontal[index];
        let row = nearest_index(full_row_edges, segment.y);
        if row < start_row || row > end_row {
            continue;
        }
        points.push((segment.x0, row));
        points.push((segment.x1, row));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut candidates: Vec<f64> = Vec::new();
    let mut index = 0;
    while index < points.len() {
        let mut sum = 0.0;
        let mut count = 0usize;
        let mut rows: Vec<usize> = Vec::new();
        let mut mean = points[index].0;
        while index < points.len() && (points[index].0 - mean).abs() <= CLUSTER_TOLERANCE {
            let (x, row) = points[index];
            sum += x;
            count += 1;
            mean = sum / count as f64;
            if !rows.contains(&row) {
                rows.push(row);
            }
            index += 1;
        }
        if rows.len() >= 2 && rows.len() * 5 >= boundary_rows * 3 {
            candidates.push(mean);
        }
    }
    (candidates.first().copied(), candidates.last().copied())
}

fn region_grid(
    full: &Grid,
    component: &Component,
    horizontal: &[Horizontal],
    vertical: &[Vertical],
    group: &RowGroup,
) -> Option<Grid> {
    let all_rows = group.start == 0 && group.end + 1 == full.n_rows();
    let mut edges: Vec<f64> = if all_rows {
        full.col_edges.clone()
    } else {
        let mut selected: Vec<usize> = group.edges.clone();
        selected.sort_unstable();
        selected.dedup();
        selected
            .into_iter()
            .map(|edge| full.col_edges[edge])
            .collect()
    };
    edges.sort_by(|a, b| a.total_cmp(b));

    let (left_endpoint, right_endpoint) = implicit_outer_boundaries(
        component,
        horizontal,
        &full.row_edges,
        group.start,
        group.end + 1,
    );
    if let Some(left) = left_endpoint {
        if edges
            .first()
            .is_none_or(|&edge| left < edge - CLUSTER_TOLERANCE)
        {
            edges.push(left);
        }
    }
    if let Some(right) = right_endpoint {
        if edges
            .last()
            .is_none_or(|&edge| right > edge + CLUSTER_TOLERANCE)
        {
            edges.push(right);
        }
    }
    edges.sort_by(|a, b| a.total_cmp(b));
    let mut col_edges: Vec<f64> = Vec::new();
    for edge in edges {
        if col_edges
            .last()
            .is_none_or(|&last| edge - last > CLUSTER_TOLERANCE * 0.01)
        {
            col_edges.push(edge);
        }
    }
    if col_edges.len() < 2 {
        return None;
    }

    let row_edges = full.row_edges[group.start..=group.end + 1].to_vec();
    let row_intervals = full.row_intervals[group.start..=group.end + 1].to_vec();
    let mut col_intervals: Vec<Vec<(f64, f64)>> = vec![Vec::new(); col_edges.len()];
    for &index in &component.vertical {
        let segment = &vertical[index];
        let edge = nearest_index(&col_edges, segment.x);
        if (col_edges[edge] - segment.x).abs() <= CLUSTER_TOLERANCE + 1e-6 {
            col_intervals[edge].push((segment.y0, segment.y1));
        }
    }
    for intervals in &mut col_intervals {
        merge_intervals(intervals);
    }
    Some(Grid {
        col_edges,
        row_edges,
        row_intervals,
        col_intervals,
    })
}

/// Collapse empty paper-thin row bands between nearly touching horizontal
/// rules (for example a caption rule 2 pt above a row of boxed digits).
/// Only bands shorter than [`JOIN_TOLERANCE`] with no vertical rule crossing
/// them and no glyph inside are merged; real rows are never touched.
fn collapse_thin_empty_rows(mut grid: Grid, chars: &[PdfChar]) -> Grid {
    let mut row = 0usize;
    while row + 1 < grid.row_edges.len() {
        let top = grid.row_edges[row];
        let bottom = grid.row_edges[row + 1];
        let height = bottom - top;
        if height <= 0.0 {
            grid.row_edges.remove(row + 1);
            let mut intervals = std::mem::take(&mut grid.row_intervals[row]);
            if row + 1 < grid.row_intervals.len() {
                intervals.extend(grid.row_intervals[row + 1].clone());
                merge_intervals(&mut intervals);
                grid.row_intervals.remove(row + 1);
            }
            grid.row_intervals[row] = intervals;
            continue;
        }
        if height <= JOIN_TOLERANCE {
            let crossed = grid
                .col_intervals
                .iter()
                .any(|intervals| coverage_in(intervals, top, bottom) > 1e-6);
            let x0 = grid.col_edges[0];
            let x1 = grid.col_edges[grid.col_edges.len() - 1];
            let contains_text = chars.iter().any(|ch| {
                if !is_text_char(ch) {
                    return false;
                }
                let cx = (ch.bbox[0] + ch.bbox[2]) / 2.0;
                let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
                cy >= top && cy <= bottom && cx >= x0 && cx <= x1
            });
            if !crossed && !contains_text {
                let merged = (top + bottom) / 2.0;
                grid.row_edges[row] = merged;
                grid.row_edges.remove(row + 1);
                let mut intervals = std::mem::take(&mut grid.row_intervals[row]);
                intervals.extend(grid.row_intervals[row + 1].clone());
                merge_intervals(&mut intervals);
                grid.row_intervals[row] = intervals;
                grid.row_intervals.remove(row + 1);
                continue;
            }
        }
        row += 1;
    }
    grid
}

fn cell_fill(bbox: BBox, fills: &[(BBox, String)]) -> String {
    let area = ((bbox[2] - bbox[0]) * (bbox[3] - bbox[1])).max(1.0);
    // Some producers paint one cell background as several rectangles (for
    // example strips around each text line), so no single fill covers 60% of
    // the cell. Accumulate coverage per colour before choosing the dominant
    // background.
    let mut colors: Vec<(String, f64)> = Vec::new();
    for (fill_bbox, color) in fills {
        let overlap_x = (bbox[2].min(fill_bbox[2]) - bbox[0].max(fill_bbox[0])).max(0.0);
        let overlap_y = (bbox[3].min(fill_bbox[3]) - bbox[1].max(fill_bbox[1])).max(0.0);
        let overlap = overlap_x * overlap_y;
        if overlap <= 0.0 {
            continue;
        }
        if let Some((_, covered)) = colors.iter_mut().find(|(seen, _)| seen == color) {
            *covered += overlap;
        } else {
            colors.push((color.clone(), overlap));
        }
    }
    colors
        .into_iter()
        .filter(|(_, covered)| *covered >= COVERAGE_MIN * area)
        .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
        .map(|(color, _)| color)
        .unwrap_or_default()
}

fn border_style(primitives: &[GraphicPrimitive], bbox: BBox) -> (String, f64) {
    let mut colors: Vec<String> = Vec::new();
    let mut widths: Vec<f64> = Vec::new();
    let margin = 3.0;

    for prim in primitives {
        let Some([x0, top, x1, bottom]) = normalized_bbox(prim.bbox) else {
            continue;
        };
        if x0 < bbox[0] - margin
            || x1 > bbox[2] + margin
            || top < bbox[1] - margin
            || bottom > bbox[3] + margin
        {
            continue;
        }
        match prim.kind {
            GraphicKind::Line => {
                if !has_visible_stroke(prim) {
                    continue;
                }
                if prim.stroke_width.is_finite() && prim.stroke_width > 0.0 {
                    widths.push(prim.stroke_width);
                }
                colors.push(prim.stroke_color.clone());
            }
            GraphicKind::Rect => {
                let width = x1 - x0;
                let height = bottom - top;
                if !has_visible_stroke(prim) {
                    if prim.fill_color.is_empty() || is_white_hex(&prim.fill_color) {
                        continue;
                    }
                    if width.min(height) > THIN_RECT {
                        continue;
                    }
                    colors.push(prim.fill_color.clone());
                    let thickness = width.min(height);
                    if thickness > 0.0 {
                        widths.push(thickness);
                    }
                } else {
                    colors.push(prim.stroke_color.clone());
                    if prim.stroke_width.is_finite() && prim.stroke_width > 0.0 {
                        widths.push(prim.stroke_width);
                    }
                }
            }
            GraphicKind::Curve => {
                if !has_visible_stroke(prim) {
                    continue;
                }
                colors.push(prim.stroke_color.clone());
                if prim.stroke_width.is_finite() && prim.stroke_width > 0.0 {
                    widths.push(prim.stroke_width);
                }
            }
            GraphicKind::Polygon => {}
        }
    }

    let color = dominant(&colors);
    let width = round2(median(widths));
    (color, width)
}

fn is_text_char(ch: &PdfChar) -> bool {
    let [x0, top, x1, bottom] = ch.bbox;
    if ![x0, top, x1, bottom].iter().all(|value| value.is_finite()) {
        return false;
    }
    // Collapsed boxes of synthetic spaces/breaks carry no glyph geometry.
    if x1 <= x0 || bottom <= top {
        return false;
    }
    if ch.text.is_empty() || ch.text.chars().all(char::is_whitespace) {
        return false;
    }
    ch.text == "\u{7f}" || !ch.text.chars().any(char::is_control)
}

/// Group cell glyphs into visual lines by vertical centre; returns
/// `(left, right, centre_y)` for each line.
struct CellLineAcc {
    left: f64,
    right: f64,
    sum_y: f64,
    count: usize,
}

impl CellLineAcc {
    fn center(&self) -> f64 {
        self.sum_y / self.count as f64
    }
}

fn cell_alignment_lines(chars: &[&PdfChar]) -> Vec<(f64, f64, f64)> {
    if chars.is_empty() {
        return Vec::new();
    }
    let sizes: Vec<f64> = chars
        .iter()
        .map(|ch| ch.font_size)
        .filter(|size| size.is_finite() && *size > 0.0)
        .collect();
    let size = if sizes.is_empty() {
        10.0
    } else {
        sizes.iter().sum::<f64>() / sizes.len() as f64
    };
    let tolerance = (0.5 * size).max(2.0);
    let mut sorted: Vec<&PdfChar> = chars.to_vec();
    sorted.sort_by(|a, b| {
        let ya = (a.bbox[1] + a.bbox[3]) / 2.0;
        let yb = (b.bbox[1] + b.bbox[3]) / 2.0;
        ya.total_cmp(&yb)
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });
    let mut lines: Vec<CellLineAcc> = Vec::new();
    for ch in sorted {
        let center = (ch.bbox[1] + ch.bbox[3]) / 2.0;
        if let Some(last) = lines.last_mut() {
            if (center - last.center()).abs() <= tolerance {
                last.left = last.left.min(ch.bbox[0]);
                last.right = last.right.max(ch.bbox[2]);
                last.sum_y += center;
                last.count += 1;
                continue;
            }
        }
        lines.push(CellLineAcc {
            left: ch.bbox[0],
            right: ch.bbox[2],
            sum_y: center,
            count: 1,
        });
    }
    lines
        .into_iter()
        .map(|line| (line.left, line.right, line.center()))
        .collect()
}

/// Port of `ingest.py::_cell_alignment`, extended to inspect multi-line cells:
/// justified wrapped cells fill the cell width on every line except the last,
/// which shares the left edge; the global bounding box alone would call them
/// centered.
fn cell_alignment(chars: &[&PdfChar], bbox: BBox, rotated: bool) -> String {
    if chars.is_empty() {
        return String::new();
    }
    let [x0, _top, x1, _bottom] = bbox;
    if rotated {
        // Vertical header text is centred across its rotated cell; applying
        // horizontal gap heuristics to a stacked glyph box mislabels it as
        // right-aligned.
        return "center".to_string();
    }
    let lines = cell_alignment_lines(chars);
    if lines.len() >= 2 {
        let lefts: Vec<f64> = lines.iter().map(|line| line.0).collect();
        let rights: Vec<f64> = lines.iter().map(|line| line.1).collect();
        let centers: Vec<f64> = lines.iter().map(|line| (line.0 + line.1) / 2.0).collect();
        let range = |values: &[f64]| {
            let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            hi - lo
        };
        let tolerance = 2.0;
        let left_aligned = range(&lefts) <= tolerance;
        let right_aligned = range(&rights) <= tolerance;
        let center_aligned = range(&centers) <= tolerance;
        if left_aligned {
            let nonlast = &rights[..rights.len() - 1];
            let nonlast_aligned = range(nonlast) <= tolerance;
            let max_right = rights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let left_gap = (lefts.iter().copied().fold(f64::INFINITY, f64::min) - x0).max(0.0);
            let right_gap = (x1 - max_right).max(0.0);
            let mean_nonlast_width = lines[..lines.len() - 1]
                .iter()
                .map(|line| line.1 - line.0)
                .sum::<f64>()
                / (lines.len() - 1) as f64;
            let width = (x1 - x0).max(1.0);
            // Centered header text often has near-equal line widths and
            // symmetric margins; only full-width flushed lines are justified.
            if nonlast_aligned
                && right_gap <= (left_gap + 3.0).max(6.0)
                && mean_nonlast_width >= 0.80 * width
            {
                return "justify".to_string();
            }
            // Several flush-left lines with varying right edges are still a
            // left-aligned cell even when the longest line happens to come
            // close to both cell borders (the global gap heuristic below
            // would otherwise call it centred).
            if !right_aligned {
                return "left".to_string();
            }
        }
        if center_aligned {
            let widths: Vec<f64> = lines.iter().map(|line| line.1 - line.0).collect();
            if range(&widths) > tolerance {
                return "center".to_string();
            }
        }
        if right_aligned && !left_aligned {
            return "right".to_string();
        }
    }
    let left = chars
        .iter()
        .map(|ch| ch.bbox[0])
        .fold(f64::INFINITY, f64::min);
    let right = chars
        .iter()
        .map(|ch| ch.bbox[2])
        .fold(f64::NEG_INFINITY, f64::max);
    let width = (x1 - x0).max(1.0);
    let left_gap = (left - x0).max(0.0);
    let right_gap = (x1 - right).max(0.0);
    if left_gap > 4.0 && right_gap > 4.0 && (left_gap - right_gap).abs() <= 3.0 {
        return "center".to_string();
    }
    if left_gap > 6.0 && right_gap < (left_gap * 0.45).max(3.0) && (right - left) < width * 0.85 {
        return "right".to_string();
    }
    "left".to_string()
}

/// Infer vertical text rotation (0/90/270) from stacked glyph geometry.
///
/// `PdfChar` carries no text matrix, so rotated cells are recognised by their
/// layout: glyphs advance vertically (their content order moves along y) while
/// sitting in one or a few narrow x columns (wrapped vertical headers put
/// several lines side by side). Content order bottom-to-top is 90 degrees
/// (bottom-to-top in the model), top-to-bottom is 270.
fn explicit_cell_rotation(chars: &[&PdfChar]) -> Option<f64> {
    if chars.is_empty() {
        return None;
    }
    let mut count90 = 0usize;
    let mut count270 = 0usize;
    let mut legacy_rotated = 0usize;
    for ch in chars {
        let rotation = ch.rotation.rem_euclid(360.0);
        if (rotation - 90.0).abs() < 1.0 {
            count90 += 1;
        } else if (rotation - 270.0).abs() < 1.0 {
            count270 += 1;
        } else if ch.rotated {
            // Hand-built test glyphs may only set the `rotated` flag.
            legacy_rotated += 1;
        }
    }
    let vertical = count90 + count270;
    if vertical > 0 {
        if vertical * 2 >= chars.len() {
            return Some(if count270 > count90 { 270.0 } else { 90.0 });
        }
        return Some(0.0);
    }
    if legacy_rotated > 0 {
        return None;
    }
    // Every real extracted glyph carries an explicit rotation; zero means the
    // cell text is horizontal even when its narrow column wraps into a tall
    // stack of short lines (e.g. "????-/????,/%").
    Some(0.0)
}

fn cell_rotation(chars: &[&PdfChar], font_size: f64) -> f64 {
    if let Some(rotation) = explicit_cell_rotation(chars) {
        return rotation;
    }
    // Legacy geometric fallback for synthetic glyphs that only carry
    // `rotated = true`.
    if chars.len() < 2 {
        return 0.0;
    }
    let size = if font_size > 0.0 { font_size } else { 10.0 };
    let min_x = chars
        .iter()
        .map(|ch| (ch.bbox[0] + ch.bbox[2]) / 2.0)
        .fold(f64::INFINITY, f64::min);
    let max_x = chars
        .iter()
        .map(|ch| (ch.bbox[0] + ch.bbox[2]) / 2.0)
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = chars
        .iter()
        .map(|ch| (ch.bbox[1] + ch.bbox[3]) / 2.0)
        .fold(f64::INFINITY, f64::min);
    let max_y = chars
        .iter()
        .map(|ch| (ch.bbox[1] + ch.bbox[3]) / 2.0)
        .fold(f64::NEG_INFINITY, f64::max);
    if max_y - min_y <= max_x - min_x {
        return 0.0;
    }
    let x_tolerance = (0.22 * size).max(0.8);
    let mut clusters: Vec<Vec<&PdfChar>> = Vec::new();
    let mut centers: Vec<f64> = Vec::new();
    for ch in chars {
        let x = (ch.bbox[0] + ch.bbox[2]) / 2.0;
        let mut best: Option<(usize, f64)> = None;
        for (index, center) in centers.iter().enumerate() {
            let distance = (x - center).abs();
            if distance <= x_tolerance && best.is_none_or(|(_, best)| distance < best) {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, _)) => {
                let count = clusters[index].len() as f64;
                centers[index] = (centers[index] * count + x) / (count + 1.0);
                clusters[index].push(ch);
            }
            None => {
                centers.push(x);
                clusters.push(vec![ch]);
            }
        }
    }
    let mut sign = 0.0_f64;
    let mut moves = 0usize;
    for cluster in &clusters {
        let mut prev_y: Option<f64> = None;
        for ch in cluster {
            let y = (ch.bbox[1] + ch.bbox[3]) / 2.0;
            if let Some(prev) = prev_y {
                let delta = y - prev;
                if delta.abs() < 0.25 * size {
                    continue;
                }
                if delta.abs() > 2.5 * size {
                    return 0.0;
                }
                let step = delta.signum();
                if sign == 0.0 {
                    sign = step;
                } else if step != sign {
                    return 0.0;
                }
                moves += 1;
            }
            prev_y = Some(y);
        }
    }
    if moves == 0 || moves * 2 < chars.len() {
        return 0.0;
    }
    if sign < 0.0 {
        90.0
    } else {
        270.0
    }
}

/// Build one reading-order line for a cluster of rotated cell glyphs.
///
/// Vertical headers wrap into several parallel lines (side by side across the
/// column), so each x-cluster becomes a separate visual line with its own
/// reading-order text. `cell_chars` preserves content order and keeps spaces.
fn rotated_cell_lines(
    cell_chars: &[PdfChar],
    text_chars: &[&PdfChar],
    font_size: f64,
) -> Vec<TextLine> {
    if text_chars.is_empty() {
        return Vec::new();
    }
    let size = if font_size > 0.0 { font_size } else { 10.0 };
    let x_tolerance = (0.22 * size).max(0.8);
    let mut centers: Vec<f64> = Vec::new();
    let mut counts: Vec<usize> = Vec::new();
    for ch in text_chars {
        let x = (ch.bbox[0] + ch.bbox[2]) / 2.0;
        let mut best: Option<(usize, f64)> = None;
        for (index, center) in centers.iter().enumerate() {
            let distance = (x - center).abs();
            if distance <= x_tolerance && best.is_none_or(|(_, bd)| distance < bd) {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, _)) => {
                let count = counts[index] as f64;
                centers[index] = (centers[index] * count + x) / (count + 1.0);
                counts[index] += 1;
            }
            None => {
                centers.push(x);
                counts.push(1);
            }
        }
    }
    if centers.is_empty() {
        return Vec::new();
    }
    let mut grouped: Vec<Vec<&PdfChar>> = vec![Vec::new(); centers.len()];
    for ch in cell_chars {
        if ch.text.is_empty() {
            continue;
        }
        let x = (ch.bbox[0] + ch.bbox[2]) / 2.0;
        let mut nearest = 0usize;
        let mut nearest_distance = f64::INFINITY;
        for (index, center) in centers.iter().enumerate() {
            let distance = (x - center).abs();
            if distance < nearest_distance {
                nearest = index;
                nearest_distance = distance;
            }
        }
        if nearest_distance <= x_tolerance * 2.5 {
            grouped[nearest].push(ch);
        }
    }
    grouped
        .iter()
        .filter_map(|chars| build_rotated_line(chars, font_size))
        .collect()
}

/// Build rotated header lines from glyph geometry, ignoring content-stream
/// order. PDF producers often paint chunks of a vertical header out of reading
/// order (for example one letter/"word segment last), so each visual line is
/// grouped by its cross-axis coordinate and then sorted along the baseline:
/// bottom-to-top (90 degrees) reads from larger y to smaller y, top-to-bottom
/// (270 degrees) reads from smaller y to larger y. Wrapped vertical lines are
/// ordered left-to-right for bottom-to-top headers and right-to-left for
/// top-to-bottom headers, matching how a rotated multi-line text block reads.
fn rotated_cell_lines_ordered(
    cell_chars: &[PdfChar],
    text_chars: &[&PdfChar],
    font_size: f64,
    rotation: f64,
) -> Vec<TextLine> {
    if text_chars.is_empty() {
        return Vec::new();
    }
    let size = if font_size > 0.0 { font_size } else { 10.0 };
    let x_tolerance = (0.45 * size).max(1.0);
    let mut centers: Vec<f64> = Vec::new();
    let mut counts: Vec<usize> = Vec::new();
    for ch in text_chars {
        let x = (ch.bbox[0] + ch.bbox[2]) / 2.0;
        let mut best: Option<(usize, f64)> = None;
        for (index, center) in centers.iter().enumerate() {
            let distance = (x - center).abs();
            if distance <= x_tolerance && best.is_none_or(|(_, bd)| distance < bd) {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, _)) => {
                let count = counts[index] as f64;
                centers[index] = (centers[index] * count + x) / (count + 1.0);
                counts[index] += 1;
            }
            None => {
                centers.push(x);
                counts.push(1);
            }
        }
    }
    if centers.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..centers.len()).collect();
    if (rotation - 270.0).abs() <= 1.0 {
        order.sort_by(|&a, &b| centers[b].total_cmp(&centers[a]));
    } else {
        order.sort_by(|&a, &b| centers[a].total_cmp(&centers[b]));
    }
    let mut result = Vec::new();
    for index in order {
        let mut line_chars: Vec<&PdfChar> = Vec::new();
        for ch in cell_chars {
            if ch.text.is_empty() {
                continue;
            }
            let x = (ch.bbox[0] + ch.bbox[2]) / 2.0;
            let mut nearest = 0usize;
            let mut nearest_distance = f64::INFINITY;
            for (line_index, line_center) in centers.iter().enumerate() {
                let distance = (x - line_center).abs();
                if distance < nearest_distance {
                    nearest = line_index;
                    nearest_distance = distance;
                }
            }
            if nearest == index && nearest_distance <= x_tolerance * 2.5 {
                line_chars.push(ch);
            }
        }
        if line_chars.is_empty() {
            continue;
        }
        if (rotation - 270.0).abs() <= 1.0 {
            line_chars.sort_by(|a, b| {
                let ay = (a.bbox[1] + a.bbox[3]) / 2.0;
                let by = (b.bbox[1] + b.bbox[3]) / 2.0;
                ay.total_cmp(&by)
            });
        } else {
            line_chars.sort_by(|a, b| {
                let ay = (a.bbox[1] + a.bbox[3]) / 2.0;
                let by = (b.bbox[1] + b.bbox[3]) / 2.0;
                by.total_cmp(&ay)
            });
        }
        if let Some(line) = build_rotated_line(&line_chars, font_size) {
            result.push(line);
        }
    }
    result
}

fn build_rotated_line(cell_chars: &[&PdfChar], font_size: f64) -> Option<TextLine> {
    let text_chars: Vec<&&PdfChar> = cell_chars.iter().filter(|ch| is_text_char(ch)).collect();
    if text_chars.is_empty() {
        return None;
    }
    let visible: Vec<&PdfChar> = cell_chars
        .iter()
        .copied()
        .filter(|ch| !ch.text.is_empty() && ch.bbox[2] > ch.bbox[0] && ch.bbox[3] > ch.bbox[1])
        .collect();
    let mut gaps: Vec<f64> = Vec::new();
    for pair in visible.windows(2) {
        let previous = pair[0];
        let ch = pair[1];
        let prev_center = (previous.bbox[1] + previous.bbox[3]) / 2.0;
        let cur_center = (ch.bbox[1] + ch.bbox[3]) / 2.0;
        let gap = if cur_center < prev_center {
            previous.bbox[1] - ch.bbox[3]
        } else {
            ch.bbox[1] - previous.bbox[3]
        };
        if gap.is_finite() && gap > 0.0 {
            gaps.push(gap);
        }
    }
    gaps.sort_by(|a, b| a.total_cmp(b));
    let median_gap = gaps.get(gaps.len() / 2).copied().unwrap_or(0.0);
    let gap_threshold = median_gap + (font_size * 0.15).max(0.8);
    let mut raw = String::new();
    let mut prev: Option<&PdfChar> = None;
    for ch in cell_chars {
        if ch.text.is_empty() {
            continue;
        }
        if ch.bbox[2] <= ch.bbox[0] || ch.bbox[3] <= ch.bbox[1] {
            // PDFium may emit synthetic white-space markers with collapsed
            // boxes; the positional gap is recovered from the surrounding
            // glyphs below.
            continue;
        }
        if let Some(previous) = prev {
            let prev_center = (previous.bbox[1] + previous.bbox[3]) / 2.0;
            let cur_center = (ch.bbox[1] + ch.bbox[3]) / 2.0;
            let gap = if cur_center < prev_center {
                previous.bbox[1] - ch.bbox[3]
            } else {
                ch.bbox[1] - previous.bbox[3]
            };
            if gap > gap_threshold && !raw.is_empty() {
                let space_w = (font_size * 0.25).max(0.5);
                let extra = (gap / space_w).round().clamp(1.0, 12.0) as usize;
                for _ in 0..extra {
                    raw.push(' ');
                }
            }
        }
        if is_text_char(ch) {
            raw.extend(ch.text.chars().filter(|c| !c.is_control()));
        } else if ch.text.chars().all(char::is_whitespace) && !raw.is_empty() {
            raw.push(' ');
        }
        prev = Some(ch);
    }
    let text = raw.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let owned: Vec<&PdfChar> = text_chars.into_iter().copied().collect();
    let bbox = [
        owned
            .iter()
            .map(|ch| ch.bbox[0])
            .fold(f64::INFINITY, f64::min),
        owned
            .iter()
            .map(|ch| ch.bbox[1])
            .fold(f64::INFINITY, f64::min),
        owned
            .iter()
            .map(|ch| ch.bbox[2])
            .fold(f64::NEG_INFINITY, f64::max),
        owned
            .iter()
            .map(|ch| ch.bbox[3])
            .fold(f64::NEG_INFINITY, f64::max),
    ];
    let names: Vec<String> = owned
        .iter()
        .map(|ch| clean_font_name(&ch.font_name))
        .collect();
    let font_name = dominant(&names);
    let colors: Vec<String> = owned.iter().map(|ch| ch.color.clone()).collect();
    let color = dominant(&colors);
    let total = owned.len();
    let bold = owned
        .iter()
        .filter(|ch| ch.bold || is_bold_font(&ch.font_name))
        .count()
        * 2
        > total;
    let italic = owned
        .iter()
        .filter(|ch| ch.italic || is_italic_font(&ch.font_name))
        .count()
        * 2
        > total;
    let run = TextRun {
        text: text.clone(),
        font_name: font_name.clone(),
        font_size,
        bold,
        italic,
        underline: false,
        color: color.clone(),
    };
    Some(TextLine {
        text,
        bbox,
        baseline: 0.0,
        marker_body_x: 0.0,
        font_size,
        font_name,
        bold,
        italic,
        color,
        runs: vec![run],
    })
}

/// Fill a cell's text, runs, dominant styles, alignment, rotation and padding.
fn fill_cell_text(cell: &mut TableCell, bbox: BBox, chars: &[PdfChar]) {
    let [x0, top, x1, bottom] = bbox;
    let mut cell_chars: Vec<PdfChar> = Vec::new();
    let mut text_chars: Vec<&PdfChar> = Vec::new();

    for ch in chars {
        if ch.text.is_empty() || !ch.bbox.iter().all(|value| value.is_finite()) {
            continue;
        }
        let center_x = (ch.bbox[0] + ch.bbox[2]) / 2.0;
        let center_y = (ch.bbox[1] + ch.bbox[3]) / 2.0;
        if !point_in_bbox(&bbox, center_x, center_y, CELL_PAD) {
            continue;
        }
        cell_chars.push(ch.clone());
        if is_text_char(ch) {
            text_chars.push(ch);
        }
    }

    if text_chars.is_empty() {
        return;
    }
    let sizes: Vec<f64> = text_chars
        .iter()
        .map(|ch| ch.font_size)
        .filter(|size| size.is_finite() && *size > 0.0)
        .collect();
    let font_size = round1(median(sizes));
    let explicit_rotation = explicit_cell_rotation(&text_chars);
    let rotation = cell_rotation(&text_chars, font_size);
    // Vertical header cells contain rotated glyphs, which the body line
    // builder intentionally skips. Build their reading-order lines before any
    // early return so text, runs and rotation all survive. Fully extracted
    // vertical text uses geometry-ordered lines; synthetic test glyphs with
    // only `rotated = true` keep the legacy content-order builder.
    let ordered_vertical = explicit_rotation.is_some_and(|value| value == 90.0 || value == 270.0);
    let lines = if ordered_vertical {
        rotated_cell_lines_ordered(&cell_chars, &text_chars, font_size, rotation)
    } else if rotation != 0.0 || text_chars.iter().any(|ch| ch.rotated) {
        let rotated = rotated_cell_lines(&cell_chars, &text_chars, font_size);
        if rotated.is_empty() {
            lines_from_chars(&cell_chars)
        } else {
            rotated
        }
    } else {
        lines_from_chars(&cell_chars)
    };
    if lines.is_empty() {
        return;
    }
    let text = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        return;
    }

    cell.text = text;
    let mut runs: Vec<TextRun> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            runs.push(TextRun {
                text: " ".to_string(),
                ..TextRun::default()
            });
        }
        runs.extend(line.runs.iter().cloned());
    }
    cell.runs = runs;
    cell.font_size = font_size;

    let names: Vec<String> = text_chars
        .iter()
        .map(|ch| clean_font_name(&ch.font_name))
        .collect();
    cell.font_name = dominant(&names);

    let total = text_chars.len();
    let bold = text_chars
        .iter()
        .filter(|ch| ch.bold || is_bold_font(&ch.font_name))
        .count();
    let italic = text_chars
        .iter()
        .filter(|ch| ch.italic || is_italic_font(&ch.font_name))
        .count();
    cell.bold = bold * 2 > total;
    cell.italic = italic * 2 > total;

    let colors: Vec<String> = text_chars.iter().map(|ch| ch.color.clone()).collect();
    cell.color = dominant(&colors);

    cell.rotation = rotation;

    let left = text_chars
        .iter()
        .map(|ch| ch.bbox[0])
        .fold(f64::INFINITY, f64::min);
    let right = text_chars
        .iter()
        .map(|ch| ch.bbox[2])
        .fold(f64::NEG_INFINITY, f64::max);
    let text_top = text_chars
        .iter()
        .map(|ch| ch.bbox[1])
        .fold(f64::INFINITY, f64::min);
    let text_bottom = text_chars
        .iter()
        .map(|ch| ch.bbox[3])
        .fold(f64::NEG_INFINITY, f64::max);
    cell.pad_left = round2((left - x0).max(0.0));
    cell.pad_right = round2((x1 - right).max(0.0));
    cell.pad_top = round2((text_top - top).max(0.0));
    cell.pad_bottom = round2((bottom - text_bottom).max(0.0));

    let tol = (0.25 * font_size).max(1.5);
    if rotation != 0.0 {
        // Rotated headers read along the vertical axis: Word's paragraph
        // alignment follows that reading direction, while w:vAlign positions
        // the (possibly wrapped) text block across the cell width. Derived
        // from the clamped loose glyph pads (loose rotated boxes extend
        // slightly past cell borders, so avoid raw negative gaps).
        let (start_gap, end_gap) = if (45.0..225.0).contains(&rotation) {
            (cell.pad_bottom, cell.pad_top)
        } else {
            (cell.pad_top, cell.pad_bottom)
        };
        cell.align = if (start_gap - end_gap).abs() <= tol {
            "center".to_string()
        } else if start_gap < end_gap {
            "left".to_string()
        } else {
            "right".to_string()
        };
        let cross_tol = (0.35 * font_size).max(2.5);
        cell.valign = if (cell.pad_left - cell.pad_right).abs() <= cross_tol {
            "center".to_string()
        } else if cell.pad_left < cell.pad_right {
            // For btLr/tbRl cells Word's w:vAlign=top aligns the block to
            // the left edge of the unrotated cell.
            "top".to_string()
        } else {
            "bottom".to_string()
        };
    } else {
        cell.align = cell_alignment(&text_chars, bbox, false);
        let raw_top = text_top - top;
        let raw_bottom = bottom - text_bottom;
        let center_tol = (0.12 * font_size).max(1.0);
        cell.valign = if (raw_top - raw_bottom).abs() <= center_tol
            && raw_top > -center_tol
            && raw_bottom > -center_tol
        {
            "center".to_string()
        } else if raw_top <= raw_bottom {
            "top".to_string()
        } else {
            "bottom".to_string()
        };
    }

    if lines.len() >= 2 {
        let mut pitches: Vec<f64> = Vec::new();
        if rotation != 0.0 {
            // For rotated text, visual lines are laid out side-by-side across
            // the cell width: the pitch is the distance between their x
            // centres (incl. spaces, which do not start a visible line).
            let mut centers: Vec<f64> = lines
                .iter()
                .map(|line| (line.bbox[0] + line.bbox[2]) / 2.0)
                .collect();
            centers.sort_by(|a, b| a.total_cmp(b));
            pitches.extend(
                centers
                    .windows(2)
                    .map(|pair| pair[1] - pair[0])
                    .filter(|pitch| *pitch > 0.5),
            );
        } else {
            let mut baselines: Vec<f64> = lines
                .iter()
                .map(|line| {
                    if line.baseline > 0.0 {
                        line.baseline
                    } else {
                        line.bbox[1] + font_size * 0.8
                    }
                })
                .collect();
            baselines.sort_by(|a, b| a.total_cmp(b));
            pitches.extend(
                baselines
                    .windows(2)
                    .map(|pair| pair[1] - pair[0])
                    .filter(|pitch| *pitch > 0.5),
            );
        }
        pitches.sort_by(|a, b| a.total_cmp(b));
        if let Some(pitch) = pitches.get(pitches.len() / 2) {
            cell.line_pitch = round2(*pitch);
        }
    }
}

/// Extract tables drawn as vector grids or as strongly aligned borderless
/// columns on one page.
///
/// `primitives` are the page's vector paths and `chars` its text-layer
/// characters (same top-left origin PDF points). Each table is returned as a
/// `BlockKind::Table` block ordered top-to-bottom, left-to-right.
pub fn extract_vector_tables(
    primitives: &[GraphicPrimitive],
    chars: &[PdfChar],
    _page_width: f64,
    _page_height: f64,
) -> Vec<Block> {
    let mut blocks = extract_grid_tables(primitives, chars);
    if blocks.is_empty() {
        blocks.extend(extract_borderless_tables(chars));
    } else {
        let table_boxes: Vec<BBox> = blocks.iter().map(|block| block.bbox).collect();
        let remaining: Vec<PdfChar> = chars
            .iter()
            .filter(|ch| {
                let cx = (ch.bbox[0] + ch.bbox[2]) / 2.0;
                let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
                !table_boxes
                    .iter()
                    .any(|bbox| point_in_bbox(bbox, cx, cy, 0.5))
            })
            .cloned()
            .collect();
        blocks.extend(extract_borderless_tables(&remaining));
    }

    blocks.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
            .then_with(|| a.bbox[3].total_cmp(&b.bbox[3]))
            .then_with(|| a.bbox[2].total_cmp(&b.bbox[2]))
    });
    blocks
}

fn grid_bbox(grid: &Grid) -> Option<BBox> {
    let bbox = [
        *grid.col_edges.first()?,
        *grid.row_edges.first()?,
        *grid.col_edges.last()?,
        *grid.row_edges.last()?,
    ];
    bbox.iter().all(|value| value.is_finite()).then_some(bbox)
}

/// Chart/plot axes, gridlines and legend boxes can form a rule grid. Reject a
/// candidate when its box contains a cluster of diagonal line segments or
/// curves (plot data); real tables contain glyphs, not drawing curves.
fn is_plot_or_figure_region(primitives: &[GraphicPrimitive], bbox: BBox) -> bool {
    let mut noise = 0usize;
    for prim in primitives {
        let noisy = match prim.kind {
            GraphicKind::Curve => true,
            GraphicKind::Line => {
                if !has_visible_stroke(prim) {
                    false
                } else if let Some([x0, top, x1, bottom]) = normalized_bbox(prim.bbox) {
                    (x1 - x0) > CLUSTER_TOLERANCE && (bottom - top) > CLUSTER_TOLERANCE
                } else {
                    false
                }
            }
            GraphicKind::Rect | GraphicKind::Polygon => false,
        };
        if !noisy {
            continue;
        }
        let Some([x0, top, x1, bottom]) = normalized_bbox(prim.bbox) else {
            continue;
        };
        let cx = (x0 + x1) / 2.0;
        let cy = (top + bottom) / 2.0;
        if point_in_bbox(&bbox, cx, cy, 2.0) {
            noise += 1;
            if noise >= PLOT_NOISE_LIMIT {
                return true;
            }
        }
    }
    false
}

/// Add outer table columns inferred from horizontal-rule endpoints before
/// comparing/merging fragments. Many PDF tables have no outer vertical strokes
/// (only internal dividers), so the raw connected component starts at its
/// first internal column; without normalizing, one fragment with outer rules
/// and one without look like different grids (and p221/p257 fragments each had
/// only their single internal divider).
fn normalize_grid_outer_columns(
    mut grid: Grid,
    component: &Component,
    horizontal: &[Horizontal],
) -> Grid {
    let Some(&last_edge) = grid.row_edges.last() else {
        return grid;
    };
    let end_edge = grid
        .row_edges
        .iter()
        .position(|edge| (edge - last_edge).abs() < 1e-6)
        .unwrap_or(grid.row_edges.len() - 1);
    let (left, right) =
        implicit_outer_boundaries(component, horizontal, &grid.row_edges, 0, end_edge);
    if let Some(left) = left {
        if grid
            .col_edges
            .first()
            .is_none_or(|first| left < *first - 2.0)
        {
            grid.col_edges.insert(0, left);
            grid.col_intervals.insert(0, Vec::new());
        }
    }
    if let Some(right) = right {
        if grid.col_edges.last().is_none_or(|last| right > *last + 2.0) {
            grid.col_edges.push(right);
            grid.col_intervals.push(Vec::new());
        }
    }
    prune_unused_column_edges(grid)
}

fn extract_grid_tables(primitives: &[GraphicPrimitive], chars: &[PdfChar]) -> Vec<Block> {
    if primitives.is_empty() {
        return Vec::new();
    }
    let (horizontal, vertical) = collect_segments(primitives);
    if horizontal.is_empty() || vertical.is_empty() {
        return Vec::new();
    }
    let fills = collect_fills(primitives);
    let components = connected_components(&horizontal, &vertical);

    let mut grids: Vec<(Grid, Component, bool)> = Vec::new();
    for component in components {
        if let Some(grid) = grid_from_component(&component, &horizontal, &vertical) {
            let grid = normalize_grid_outer_columns(grid, &component, &horizontal);
            grids.push((grid, component, false));
        }
    }
    let mut grids = merge_adjacent_table_grids(grids, chars);
    extend_grids_upward(&mut grids, &horizontal, chars);

    let mut blocks = Vec::new();
    for (full_grid, component, merged) in &grids {
        let groups = if *merged {
            vec![RowGroup {
                start: 0,
                end: full_grid.n_rows().saturating_sub(1),
                key: None,
                edges: (0..full_grid.col_edges.len()).collect(),
            }]
        } else {
            split_row_groups(full_grid)
        };
        for group in groups {
            let Some(grid) = region_grid(full_grid, component, &horizontal, &vertical, &group)
            else {
                continue;
            };
            let grid = collapse_thin_empty_rows(grid, chars);
            if let Some(bbox) = grid_bbox(&grid) {
                if is_plot_or_figure_region(primitives, bbox) {
                    continue;
                }
            }
            if let Some(block) = table_block_from_grid(&grid, &fills, primitives, chars) {
                blocks.push(block);
            }
        }
    }
    blocks
}

/// Maximum height of a vertical gap bridged when reconnecting table fragments.
/// Section-header rows (full-width merged cells with no vertical rules) break a
/// PDF table into separate rule components; their bands are typically 10-25 pt
/// tall.
const MAX_TABLE_FRAGMENT_GAP: f64 = 32.0;
/// Maximum difference between matching column edges of two table fragments.
const TABLE_FRAGMENT_COLUMN_TOLERANCE: f64 = 1.6;

fn fragment_has_text_in_gap(upper: &Grid, lower: &Grid, chars: &[PdfChar]) -> bool {
    let top = *upper.row_edges.last().unwrap_or(&0.0);
    let bottom = *lower.row_edges.first().unwrap_or(&0.0);
    let x0 = upper.col_edges[0].min(lower.col_edges[0]);
    let x1 = upper
        .col_edges
        .last()
        .copied()
        .unwrap_or(x0)
        .max(lower.col_edges.last().copied().unwrap_or(x0));
    chars.iter().any(|ch| {
        is_text_char(ch) && !ch.rotated && {
            let cx = (ch.bbox[0] + ch.bbox[2]) / 2.0;
            let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
            cx >= x0 - 1.0 && cx <= x1 + 1.0 && cy >= top - 1.0 && cy <= bottom + 1.0
        }
    })
}

fn columns_of_one_grid_match(a: &Grid, b: &Grid) -> bool {
    if a.col_edges.len() == b.col_edges.len() {
        return a
            .col_edges
            .iter()
            .zip(&b.col_edges)
            .all(|(left, right)| (left - right).abs() <= TABLE_FRAGMENT_COLUMN_TOLERANCE);
    }
    let (small, large) = if a.col_edges.len() < b.col_edges.len() {
        (&a.col_edges, &b.col_edges)
    } else {
        (&b.col_edges, &a.col_edges)
    };
    if small.len() < 2
        || large.len() < 2
        || !small.iter().all(|edge| {
            large
                .iter()
                .any(|other| (edge - other).abs() <= TABLE_FRAGMENT_COLUMN_TOLERANCE)
        })
    {
        return false;
    }
    // Sub-column grids occur for row/column-spanning header fragments (a
    // rowspan cell leaves the leftmost column without horizontal rules in the
    // fragment). Require the smaller grid to cover a substantial horizontal
    // part of the larger table, not a stray tiny one-column box.
    let small_span = small.last().unwrap() - small.first().unwrap();
    let large_span = large.last().unwrap() - large.first().unwrap();
    large_span > 0.0 && small_span >= 0.35 * large_span
}

fn grids_form_same_table(upper: &Grid, lower: &Grid, chars: &[PdfChar]) -> bool {
    if upper.col_edges.len() < 2 || lower.col_edges.len() < 2 {
        return false;
    }
    if !columns_of_one_grid_match(upper, lower) {
        return false;
    }
    let Some(&upper_bottom) = upper.row_edges.last() else {
        return false;
    };
    let Some(&lower_top) = lower.row_edges.first() else {
        return false;
    };
    let gap = lower_top - upper_bottom;
    if !(gap.is_finite() && (-0.5..=MAX_TABLE_FRAGMENT_GAP).contains(&gap)) {
        return false;
    }
    if gap.abs() <= 0.5 {
        // Adjacent fragments share a border rule (for example a rowspan header
        // grid ending exactly where the body grid begins).
        return true;
    }
    // The band between two fragments must contain the full-width section-row
    // label (or another real row); blank gaps between unrelated tables stay
    // separate.
    fragment_has_text_in_gap(upper, lower, chars)
}

fn merge_two_grids(upper: Grid, lower: Grid) -> Grid {
    // Union the column edges: a rowspan header fragment may start at the
    // first internal divider and omit the outer column that the body grid
    // contains. Intervals are remapped onto the unified edge list.
    let mut col_edges = upper.col_edges.clone();
    for &candidate in &lower.col_edges {
        if !col_edges
            .iter()
            .any(|edge| (edge - candidate).abs() <= CLUSTER_TOLERANCE)
        {
            col_edges.push(candidate);
        }
    }
    col_edges.sort_by(|a, b| a.total_cmp(b));
    let mut col_intervals: Vec<Vec<(f64, f64)>> = vec![Vec::new(); col_edges.len()];
    for (old_edges, old_intervals) in [
        (&upper.col_edges, &upper.col_intervals),
        (&lower.col_edges, &lower.col_intervals),
    ] {
        for (index, intervals) in old_intervals.iter().enumerate() {
            if index >= old_edges.len() {
                continue;
            }
            let target = nearest_index(&col_edges, old_edges[index]);
            col_intervals[target].extend(intervals.iter().copied());
        }
    }
    for intervals in &mut col_intervals {
        merge_intervals(intervals);
    }

    let mut row_edges = upper.row_edges.clone();
    let mut row_intervals = upper.row_intervals.clone();
    let last_edge = *row_edges.last().unwrap_or(&f64::NAN);
    for (index, &edge) in lower.row_edges.iter().enumerate() {
        if (edge - last_edge).abs() > 0.01 {
            row_edges.push(edge);
            row_intervals.push(lower.row_intervals[index].clone());
        } else if let Some(last) = row_intervals.last_mut() {
            last.extend(lower.row_intervals[index].iter().copied());
            merge_intervals(last);
        }
    }
    Grid {
        col_edges,
        row_edges,
        row_intervals,
        col_intervals,
    }
}

/// Reconnect the rule-grid fragments of one logical table. A full-width merged
/// row ("??????? I", "???????? ???????", "?????????, ?????????") carries no
/// vertical dividers, so PDF rules above and below it form independent
/// connected components. Merging those components with matching columns and a
/// text-bearing gap restores the original table grid and lets the section
/// label become a colspan cell instead of a stray paragraph/heading.
fn merge_adjacent_table_grids(
    grids: Vec<(Grid, Component, bool)>,
    chars: &[PdfChar],
) -> Vec<(Grid, Component, bool)> {
    let mut sorted = grids;
    sorted.sort_by(|a, b| {
        let ay = a.0.row_edges.first().copied().unwrap_or(0.0);
        let by = b.0.row_edges.first().copied().unwrap_or(0.0);
        ay.total_cmp(&by)
            .then_with(|| a.0.col_edges[0].total_cmp(&b.0.col_edges[0]))
    });
    let mut merged: Vec<(Grid, Component, bool)> = Vec::new();
    for (grid, component, was_merged) in sorted {
        let mut current = (grid, component, was_merged);
        loop {
            let mut found: Option<usize> = None;
            for (index, existing) in merged.iter().enumerate() {
                // Only reconnect grids in vertical order: the existing cluster
                // must lie above the current fragment.
                if existing
                    .0
                    .row_edges
                    .last()
                    .copied()
                    .unwrap_or(f64::INFINITY)
                    <= current
                        .0
                        .row_edges
                        .first()
                        .copied()
                        .unwrap_or(f64::NEG_INFINITY)
                        + 0.5
                    && grids_form_same_table(&existing.0, &current.0, chars)
                {
                    found = Some(index);
                    break;
                }
            }
            let Some(index) = found else {
                break;
            };
            let (upper, mut upper_component, _) = merged.remove(index);
            let (lower, lower_component, _) = current;
            upper_component
                .horizontal
                .extend(lower_component.horizontal);
            upper_component.vertical.extend(lower_component.vertical);
            current = (merge_two_grids(upper, lower), upper_component, true);
        }
        merged.push(current);
    }
    merged.sort_by(|a, b| {
        let ay = a.0.row_edges.first().copied().unwrap_or(0.0);
        let by = b.0.row_edges.first().copied().unwrap_or(0.0);
        ay.total_cmp(&by)
            .then_with(|| a.0.col_edges[0].total_cmp(&b.0.col_edges[0]))
    });
    merged
}

/// Maximum distance above a grid where full-width header rows without any
/// vertical divider (for example a corporate-structure table beginning with
/// full-width "???????" / "??????????????" bands) are reattached.
const MAX_TABLE_HEADER_EXTENSION: f64 = 80.0;
/// Near-coincident horizontal strokes that describe one visual row boundary
/// (double rules, thin shading bands) are clustered this far apart.
const HEADER_EDGE_CLUSTER: f64 = 4.0;

fn extend_grids_upward(
    grids: &mut [(Grid, Component, bool)],
    horizontal: &[Horizontal],
    chars: &[PdfChar],
) {
    let occupied: Vec<(f64, f64, f64, f64)> = grids
        .iter()
        .filter_map(|(grid, _, _)| {
            Some((
                *grid.col_edges.first()?,
                *grid.col_edges.last()?,
                *grid.row_edges.first()?,
                *grid.row_edges.last()?,
            ))
        })
        .collect();
    for (grid_index, (grid, _, merged)) in grids.iter_mut().enumerate() {
        if grid.col_edges.len() < 2 || grid.row_edges.is_empty() {
            continue;
        }
        let left = grid.col_edges[0];
        let right = *grid.col_edges.last().unwrap();
        let top = grid.row_edges[0];
        let min_y = top - MAX_TABLE_HEADER_EXTENSION;
        let mut ys: Vec<f64> = horizontal
            .iter()
            .filter(|segment| {
                // The rule must span this table's own width, not a wider
                // neighbouring table positioned above it.
                segment.y < top - 0.5
                    && segment.y >= min_y
                    && (segment.x0 - left).abs() <= 4.0
                    && (segment.x1 - right).abs() <= 4.0
            })
            .map(|segment| segment.y)
            .collect();
        if ys.is_empty() {
            continue;
        }
        ys.sort_by(|a, b| a.total_cmp(b));
        let mut edges: Vec<f64> = Vec::new();
        for y in ys {
            if let Some(last) = edges.last_mut() {
                if y - *last <= HEADER_EDGE_CLUSTER {
                    *last = (*last + y) / 2.0;
                    continue;
                }
            }
            edges.push(y);
        }
        // Require real text in the bands to be absorbed; a bare rule close to
        // a table (caption underline, page decoration) is not a header row.
        let topmost = *edges.first().unwrap();
        let has_text = chars.iter().any(|ch| {
            if !is_text_char(ch) {
                return false;
            }
            let cx = (ch.bbox[0] + ch.bbox[2]) / 2.0;
            let cy = (ch.bbox[1] + ch.bbox[3]) / 2.0;
            cx >= left - 1.0 && cx <= right + 1.0 && cy >= topmost - 1.0 && cy <= top
        });
        if !has_text {
            continue;
        }
        // Do not swallow horizontal rules of another table lying directly
        // above in the same horizontal band (stacked same-width tables).
        let blocked = occupied
            .iter()
            .enumerate()
            .any(|(index, &(ol, or, ot, ob))| {
                index != grid_index
                    && or > left + 2.0
                    && ol < right - 2.0
                    && ot < top - 0.5
                    && ob > topmost + 0.5
            });
        if blocked {
            continue;
        }
        let mut new_intervals: Vec<Vec<(f64, f64)>> = Vec::new();
        for &edge_y in &edges {
            let mut intervals: Vec<(f64, f64)> = horizontal
                .iter()
                .filter(|segment| (segment.y - edge_y).abs() <= HEADER_EDGE_CLUSTER)
                .map(|segment| (segment.x0, segment.x1))
                .collect();
            merge_intervals(&mut intervals);
            new_intervals.push(intervals);
        }
        let mut row_edges = edges;
        row_edges.append(&mut grid.row_edges);
        let mut row_intervals = new_intervals;
        row_intervals.append(&mut grid.row_intervals);
        grid.row_edges = row_edges;
        grid.row_intervals = row_intervals;
        *merged = true;
    }
}

fn table_block_from_grid(
    grid: &Grid,
    fills: &[(BBox, String)],
    primitives: &[GraphicPrimitive],
    chars: &[PdfChar],
) -> Option<Block> {
    let n_rows = grid.n_rows();
    let n_cols = grid.n_cols();
    if n_rows == 0 || n_cols == 0 {
        return None;
    }

    let mut cells: Vec<Vec<Option<TableCell>>> = vec![vec![None; n_cols]; n_rows];
    let mut covered = vec![vec![false; n_cols]; n_rows];

    for row in 0..n_rows {
        for col in 0..n_cols {
            if covered[row][col] {
                continue;
            }
            let mut col_end = col + 1;
            while col_end < n_cols && !grid.vertical_present(row, col_end) && !covered[row][col_end]
            {
                col_end += 1;
            }
            let cell_x0 = grid.col_edges[col];
            let cell_x1 = grid.col_edges[col_end];

            let mut row_end = row + 1;
            while row_end < n_rows {
                let free = (col..col_end).all(|cc| !covered[row_end][cc]);
                if !free {
                    break;
                }
                if grid.horizontal_coverage(row_end, cell_x0, cell_x1) >= COVERAGE_MIN {
                    break;
                }
                if !grid.vertical_present(row_end, col) || !grid.vertical_present(row_end, col_end)
                {
                    break;
                }
                row_end += 1;
            }
            let cell_y0 = grid.row_edges[row];
            let cell_y1 = grid.row_edges[row_end];
            let cell_bbox = [cell_x0, cell_y0, cell_x1, cell_y1];

            let mut cell = TableCell {
                bbox: Some(round_bbox(cell_bbox)),
                rowspan: (row_end - row) as u32,
                colspan: (col_end - col) as u32,
                fill: cell_fill(cell_bbox, fills),
                ..TableCell::default()
            };
            fill_cell_text(&mut cell, cell_bbox, chars);
            cells[row][col] = Some(cell);

            for (rr, row_covered) in covered.iter_mut().enumerate().take(row_end).skip(row) {
                for (cc, slot) in row_covered.iter_mut().enumerate().take(col_end).skip(col) {
                    if rr != row || cc != col {
                        *slot = true;
                    }
                }
            }
        }
    }

    let mut rows: Vec<Vec<String>> = vec![vec![String::new(); n_cols]; n_rows];
    for (row_index, row_cells) in cells.iter().enumerate() {
        for (col_index, cell) in row_cells.iter().enumerate() {
            if let Some(cell) = cell {
                if !cell.text.is_empty() {
                    rows[row_index][col_index] = cell.text.clone();
                }
            }
        }
    }

    // Diagram boxes and figure axis grids form small "tables" around a
    // single label; a real table carries at least two non-empty cells.
    // A rotated single-cell strip is allowed: that is how vertical table
    // headers are tested (and occasionally appear).
    let non_empty_cells = rows
        .iter()
        .flatten()
        .filter(|text| !text.trim().is_empty())
        .count();
    let rotated_cell = cells
        .iter()
        .flatten()
        .flatten()
        .any(|cell| cell.rotation != 0.0);
    if non_empty_cells < 2 && !rotated_cell {
        return None;
    }
    // Bar-chart axes and bar rectangles can accidentally form a huge sparse
    // rule grid (for example a 13x20 grid with eight numeric labels). A real
    // table has content in most rows and columns; reject grids where fewer
    // than half of the rows or columns carry any text.
    if !rotated_cell {
        let filled_rows = cells
            .iter()
            .filter(|row| {
                row.iter()
                    .flatten()
                    .any(|cell| !cell.text.trim().is_empty())
            })
            .count();
        let filled_cols = (0..n_cols)
            .filter(|&col| {
                cells.iter().any(|row| {
                    row.get(col)
                        .and_then(|cell| cell.as_ref())
                        .is_some_and(|cell| !cell.text.trim().is_empty())
                })
            })
            .count();
        if filled_rows * 2 < n_rows || filled_cols * 2 < n_cols {
            return None;
        }
    }

    let table_bbox = [
        grid.col_edges[0],
        grid.row_edges[0],
        grid.col_edges[n_cols],
        grid.row_edges[n_rows],
    ];
    let (border_color, border_width) = border_style(primitives, table_bbox);
    let table = Table {
        rows,
        bbox: Some(round_bbox(table_bbox)),
        col_edges: grid.col_edges.iter().map(|value| round2(*value)).collect(),
        row_edges: grid.row_edges.iter().map(|value| round2(*value)).collect(),
        cells,
        border_color,
        border_width,
    };

    let mut block = Block::new(BlockKind::Table, round_bbox(table_bbox));
    block.table = Some(table);
    Some(block)
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

/// True for numeric-ish table cells: `12.4`, `1,234`, `58 000`, `31%`, `4.1M`.
fn numeric_like(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let last = trimmed.chars().last();
    let suffix = matches!(last, Some('%' | 'M' | 'K' | 'B' | 'x'));
    let body = if suffix {
        &trimmed[..trimmed.len() - last.unwrap().len_utf8()]
    } else {
        trimmed
    };
    let body = body
        .trim_start_matches(['$', '€', '£', '(', '-', '+'])
        .trim_end_matches(')');
    let cleaned: String = body
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '\u{a0}')
        .collect();
    if cleaned.is_empty() {
        return false;
    }
    cleaned.parse::<f64>().is_ok()
}

/// Strong numeric evidence for a borderless column: a number with decimals,
/// grouping, currency or a unit/percent suffix. Plain small integers are
/// common in short-cell lists (checklists, numbered affiliations) and must
/// not by themselves make a layout a table.
fn strong_numeric_like(text: &str) -> bool {
    if !numeric_like(text) {
        return false;
    }
    let trimmed = text.trim();
    trimmed.starts_with(['$', '€', '£'])
        || trimmed.contains('.')
        || trimmed.contains(',')
        || matches!(
            trimmed.chars().last(),
            Some('%' | 'M' | 'K' | 'B' | 'x' | 'X')
        )
}

#[derive(Debug, Clone)]
struct BorderlessCell {
    text: String,
    bbox: BBox,
}

fn char_center_y(ch: &PdfChar) -> f64 {
    (ch.bbox[1] + ch.bbox[3]) / 2.0
}

fn glyphs_to_cell(glyphs: &[&PdfChar]) -> Option<BorderlessCell> {
    let first = glyphs.first()?;
    let mut text = String::new();
    let mut prev: Option<&PdfChar> = None;
    let mut bbox = first.bbox;
    for glyph in glyphs {
        if let Some(previous) = prev {
            let gap = glyph.bbox[0] - previous.bbox[2];
            let threshold = (0.8_f64).max(0.35 * previous.font_size.max(glyph.font_size));
            if gap > threshold && !text.ends_with(' ') {
                text.push(' ');
            }
        }
        text.push_str(&glyph.text);
        bbox[0] = bbox[0].min(glyph.bbox[0]);
        bbox[1] = bbox[1].min(glyph.bbox[1]);
        bbox[2] = bbox[2].max(glyph.bbox[2]);
        bbox[3] = bbox[3].max(glyph.bbox[3]);
        prev = Some(glyph);
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    Some(BorderlessCell { text, bbox })
}

/// Group characters into visual rows and split each row into wide-gap cells.
///
/// The general line builder splits at detected page gutters, which can merge
/// sparse numeric columns of a borderless table; here rows are built directly
/// from glyph geometry with a generous cell-gap threshold instead.
fn borderless_rows(chars: &[PdfChar]) -> Vec<Vec<BorderlessCell>> {
    let mut glyphs: Vec<&PdfChar> = chars
        .iter()
        .filter(|ch| is_text_char(ch) && !ch.rotated)
        .collect();
    glyphs.sort_by(|a, b| {
        char_center_y(a)
            .total_cmp(&char_center_y(b))
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });
    let mut grouped: Vec<Vec<&PdfChar>> = Vec::new();
    let mut row_center = 0.0;
    let mut row_size = 10.0_f64;
    for glyph in glyphs {
        let center = char_center_y(glyph);
        if let Some(last) = grouped.last_mut() {
            let tolerance = (0.35 * row_size.max(glyph.font_size).max(1.0)).max(2.0);
            if (center - row_center).abs() <= tolerance {
                last.push(glyph);
                row_center =
                    last.iter().map(|ch| char_center_y(ch)).sum::<f64>() / last.len() as f64;
                row_size = row_size.max(glyph.font_size);
                continue;
            }
        }
        row_center = center;
        row_size = glyph.font_size;
        grouped.push(vec![glyph]);
    }

    let mut rows: Vec<Vec<BorderlessCell>> = Vec::new();
    for mut row in grouped {
        row.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        let mut cells: Vec<BorderlessCell> = Vec::new();
        let mut current: Vec<&PdfChar> = Vec::new();
        for glyph in row {
            let split = current.last().is_some_and(|previous| {
                let gap = glyph.bbox[0] - previous.bbox[2];
                let threshold = (1.5 * previous.font_size.max(glyph.font_size)).max(12.0);
                gap > threshold
            });
            if split {
                if let Some(cell) = glyphs_to_cell(&current) {
                    cells.push(cell);
                }
                current.clear();
            }
            current.push(glyph);
        }
        if let Some(cell) = glyphs_to_cell(&current) {
            cells.push(cell);
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    rows
}

/// A row whose cells are short, horizontally separated and non-overlapping.
fn borderless_row(cells: &[BorderlessCell]) -> Option<Vec<BorderlessCell>> {
    if cells.len() < 2 {
        return None;
    }
    let mut sorted: Vec<BorderlessCell> = cells.to_vec();
    sorted.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
    for cell in &sorted {
        let text = cell.text.trim();
        if text.is_empty() || word_count(text) > BORDERLESS_MAX_CELL_WORDS {
            return None;
        }
    }
    for pair in sorted.windows(2) {
        let gap = pair[1].bbox[0] - pair[0].bbox[2];
        if !gap.is_finite() || gap < BORDERLESS_MIN_GAP {
            return None;
        }
    }
    Some(sorted)
}

/// Verify aligned columns across a run of candidate rows.
///
/// Borderless layouts are easy to hallucinate from aligned short cells
/// (three-column author/affiliation blocks, checklists, multi-column lists),
/// so acceptance requires strong numeric evidence: a right-aligned column in
/// which at least 60% of cells carry decimals, currency, percent or a unit
/// suffix (plain integer lists do not qualify), plus at least four rows.
fn valid_borderless_run(run: &[Vec<BorderlessCell>]) -> bool {
    let Some(first) = run.first() else {
        return false;
    };
    let cols = first.len();
    if cols < 2 || run.iter().any(|row| row.len() != cols) {
        return false;
    }
    if run.len() < BORDERLESS_MIN_ROWS {
        return false;
    }
    let mut has_strong_numeric_column = false;
    for col in 0..cols {
        let left_min = run
            .iter()
            .map(|row| row[col].bbox[0])
            .fold(f64::INFINITY, f64::min);
        let left_max = run
            .iter()
            .map(|row| row[col].bbox[0])
            .fold(f64::NEG_INFINITY, f64::max);
        let right_min = run
            .iter()
            .map(|row| row[col].bbox[2])
            .fold(f64::INFINITY, f64::min);
        let right_max = run
            .iter()
            .map(|row| row[col].bbox[2])
            .fold(f64::NEG_INFINITY, f64::max);
        let left_aligned = left_max - left_min <= BORDERLESS_ALIGN_TOLERANCE;
        let right_aligned = right_max - right_min <= BORDERLESS_ALIGN_TOLERANCE;
        if !left_aligned && !right_aligned {
            return false;
        }
        if right_aligned {
            let strong_numeric = run
                .iter()
                .filter(|row| strong_numeric_like(&row[col].text))
                .count();
            if strong_numeric * 5 >= run.len() * 3 {
                has_strong_numeric_column = true;
            }
        }
        if col + 1 < cols {
            let column_right = right_max;
            let next_left = run
                .iter()
                .map(|row| row[col + 1].bbox[0])
                .fold(f64::INFINITY, f64::min);
            if next_left - column_right < BORDERLESS_MIN_GAP {
                return false;
            }
        }
    }
    has_strong_numeric_column
}

fn borderless_table_block(run: &[Vec<BorderlessCell>], chars: &[PdfChar]) -> Option<Block> {
    let cols = run.first()?.len();
    let rows_count = run.len();
    let mut col_min_left = vec![f64::INFINITY; cols];
    let mut col_max_right = vec![f64::NEG_INFINITY; cols];
    for row in run {
        for (col, cell) in row.iter().enumerate() {
            col_min_left[col] = col_min_left[col].min(cell.bbox[0]);
            col_max_right[col] = col_max_right[col].max(cell.bbox[2]);
        }
    }
    let mut col_edges: Vec<f64> = Vec::with_capacity(cols + 1);
    col_edges.push(col_min_left[0] - BORDERLESS_PAD);
    for &right in &col_max_right {
        let boundary = right + BORDERLESS_PAD;
        if boundary <= *col_edges.last().unwrap_or(&f64::NEG_INFINITY) {
            return None;
        }
        col_edges.push(boundary);
    }

    let row_tops: Vec<f64> = run
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| cell.bbox[1])
                .fold(f64::INFINITY, f64::min)
        })
        .collect();
    let row_bottoms: Vec<f64> = run
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| cell.bbox[3])
                .fold(f64::NEG_INFINITY, f64::max)
        })
        .collect();
    let mut row_edges: Vec<f64> = Vec::with_capacity(rows_count + 1);
    row_edges.push(row_tops[0] - BORDERLESS_PAD);
    for row in 1..rows_count {
        let boundary = (row_bottoms[row - 1] + row_tops[row]) / 2.0;
        if boundary <= *row_edges.last().unwrap_or(&f64::NEG_INFINITY) {
            return None;
        }
        row_edges.push(boundary);
    }
    let last = row_bottoms[rows_count - 1] + BORDERLESS_PAD;
    if last <= *row_edges.last().unwrap_or(&f64::NEG_INFINITY) {
        return None;
    }
    row_edges.push(last);

    let mut col_left_aligned = vec![false; cols];
    let mut col_right_aligned = vec![false; cols];
    let mut col_numeric = vec![false; cols];
    for col in 0..cols {
        let left_min = run
            .iter()
            .map(|row| row[col].bbox[0])
            .fold(f64::INFINITY, f64::min);
        let left_max = run
            .iter()
            .map(|row| row[col].bbox[0])
            .fold(f64::NEG_INFINITY, f64::max);
        let right_min = run
            .iter()
            .map(|row| row[col].bbox[2])
            .fold(f64::INFINITY, f64::min);
        let right_max = run
            .iter()
            .map(|row| row[col].bbox[2])
            .fold(f64::NEG_INFINITY, f64::max);
        col_left_aligned[col] = left_max - left_min <= BORDERLESS_ALIGN_TOLERANCE;
        col_right_aligned[col] = right_max - right_min <= BORDERLESS_ALIGN_TOLERANCE;
        let strong_numeric = run
            .iter()
            .filter(|row| strong_numeric_like(&row[col].text))
            .count();
        col_numeric[col] = strong_numeric * 5 >= run.len() * 3;
    }

    let mut cells: Vec<Vec<Option<TableCell>>> = vec![vec![None; cols]; rows_count];
    let mut rows: Vec<Vec<String>> = vec![vec![String::new(); cols]; rows_count];
    for row in 0..rows_count {
        let mut non_empty = 0usize;
        for col in 0..cols {
            // Cell boxes hug the cell content horizontally instead of starting
            // in the previous column's gutter; column edges still span the
            // full table width.
            let content = run[row][col].bbox;
            let bbox = [
                content[0] - BORDERLESS_PAD,
                row_edges[row],
                content[2] + BORDERLESS_PAD,
                row_edges[row + 1],
            ];
            let mut cell = TableCell {
                bbox: Some(round_bbox(bbox)),
                rowspan: 1,
                colspan: 1,
                ..TableCell::default()
            };
            fill_cell_text(&mut cell, bbox, chars);
            if col_right_aligned[col] && (!col_left_aligned[col] || col_numeric[col]) {
                cell.align = "right".to_string();
            } else if col_left_aligned[col] {
                cell.align = "left".to_string();
            }
            if !cell.text.trim().is_empty() {
                non_empty += 1;
                rows[row][col] = cell.text.clone();
            }
            cells[row][col] = Some(cell);
        }
        if non_empty < 2 {
            return None;
        }
    }

    let table_bbox = [
        col_edges[0],
        row_edges[0],
        col_edges[cols],
        row_edges[rows_count],
    ];
    let table = Table {
        rows,
        bbox: Some(round_bbox(table_bbox)),
        col_edges: col_edges.iter().map(|value| round2(*value)).collect(),
        row_edges: row_edges.iter().map(|value| round2(*value)).collect(),
        cells,
        border_color: String::new(),
        border_width: 0.0,
    };
    let mut block = Block::new(BlockKind::Table, round_bbox(table_bbox));
    block.table = Some(table);
    Some(block)
}

/// Detect borderless tables from strongly aligned columns of short cells.
///
/// Conservative on purpose: at least four aligned rows and two columns,
/// aligned left or right edges per column, short cell text, clear gutters,
/// and a right-aligned column with strong numeric evidence (decimals,
/// currency, percent or unit suffixes). Prose paragraphs, two-column pages and
/// short-cell three-column layouts (authors, checklists) are rejected.
fn extract_borderless_tables(chars: &[PdfChar]) -> Vec<Block> {
    if chars.is_empty() {
        return Vec::new();
    }
    let rows = borderless_rows(chars);
    if rows.len() < BORDERLESS_MIN_ROWS {
        return Vec::new();
    }
    let mut blocks = Vec::new();
    let mut run: Vec<Vec<BorderlessCell>> = Vec::new();
    let mut run_cols = 0usize;

    fn flush(run: &mut Vec<Vec<BorderlessCell>>, blocks: &mut Vec<Block>, chars: &[PdfChar]) {
        if valid_borderless_run(run) {
            if let Some(block) = borderless_table_block(run, chars) {
                blocks.push(block);
            }
        }
        run.clear();
    }

    for row in rows {
        let Some(cells) = borderless_row(&row) else {
            flush(&mut run, &mut blocks, chars);
            run_cols = 0;
            continue;
        };
        if !run.is_empty() && cells.len() != run_cols {
            flush(&mut run, &mut blocks, chars);
            run_cols = 0;
        }
        if run.is_empty() {
            run_cols = cells.len();
        }
        run.push(cells);
    }
    flush(&mut run, &mut blocks, chars);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(text: &str, x: f64, top: f64, size: f64) -> PdfChar {
        PdfChar {
            text: text.to_string(),
            bbox: [x, top, x + size * 0.5, top + size],
            baseline: 0.0,
            font_name: "Helvetica".to_string(),
            font_size: size,
            bold: false,
            italic: false,
            underline: false,
            color: "#000000".to_string(),
            rotated: false,
            rotation: 0.0,
        }
    }

    #[test]
    fn numeric_like_accepts_currency_percent_and_suffixes() {
        assert!(numeric_like("12.4"));
        assert!(numeric_like("1,234.56"));
        assert!(numeric_like("58 000"));
        assert!(numeric_like("31%"));
        assert!(numeric_like("4.1M"));
        assert!(numeric_like("($1,200)"));
        assert!(!numeric_like("Total"));
        assert!(!numeric_like(""));
        assert!(!numeric_like("12 units"));
        assert!(strong_numeric_like("12.4"));
        assert!(strong_numeric_like("31%"));
        assert!(strong_numeric_like("$1,200"));
        assert!(!strong_numeric_like("12"));
        assert!(!strong_numeric_like("Total"));
    }

    #[test]
    fn borderless_rows_need_four_rows_with_strong_numeric_evidence() {
        let mut chars = Vec::new();
        for (row, values) in [
            ["Item", "Q1", "Q2"],
            ["Alpha", "12.5", "34.5"],
            ["Beta", "56.5", "78.5"],
            ["Gamma", "90.5", "12.5"],
        ]
        .iter()
        .enumerate()
        {
            let top = 100.0 + row as f64 * 14.0;
            for (value, x) in values.iter().zip([50.0, 150.0, 240.0]) {
                chars.push(glyph(value, x, top, 10.0));
            }
        }
        let tables = extract_borderless_tables(&chars);
        assert_eq!(tables.len(), 1);
        let table = tables[0].table.as_ref().unwrap();
        assert_eq!(table.rows.len(), 4);
        assert_eq!(table.rows[0], vec!["Item", "Q1", "Q2"]);
        assert_eq!(table.rows[3], vec!["Gamma", "90.5", "12.5"]);
        assert_eq!(table.cells.len(), 4);
        assert_eq!(table.cells[0].len(), 3);
        assert_eq!(table.border_color, "");
    }

    #[test]
    fn borderless_rows_reject_short_cell_three_column_layout() {
        let mut chars = Vec::new();
        for row in 0..5 {
            let top = 100.0 + row as f64 * 16.0;
            for (word, x) in [("Research", 50.0), ("Alice", 150.0), ("Design", 250.0)] {
                chars.push(glyph(word, x, top, 10.0));
            }
        }
        assert!(extract_borderless_tables(&chars).is_empty());
        // Plain small integers in a checklist-like column are not evidence.
        let mut checklist = Vec::new();
        for row in 0..5 {
            let top = 100.0 + row as f64 * 16.0;
            checklist.push(glyph(&(row + 1).to_string(), 50.0, top, 10.0));
            checklist.push(glyph("Task", 150.0, top, 10.0));
            checklist.push(glyph("Open", 250.0, top, 10.0));
        }
        assert!(extract_borderless_tables(&checklist).is_empty());
    }

    #[test]
    fn borderless_rows_reject_two_column_prose() {
        let mut chars = Vec::new();
        for row in 0..8 {
            let top = 100.0 + row as f64 * 14.0;
            // Six spaced words per column: long prose cells, not table cells.
            for col_x in [50.0, 315.0] {
                for word in 0..6 {
                    chars.push(glyph("word", col_x + word as f64 * 10.0, top, 10.0));
                }
            }
        }
        assert!(extract_borderless_tables(&chars).is_empty());
    }
}
