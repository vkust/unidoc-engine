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
use unidoc_pdf::{GraphicKind, GraphicPrimitive, PdfChar};

use crate::lines::{clean_font_name, is_bold_font, is_italic_font, lines_from_chars};
use crate::point_in_bbox;

/// Edge clustering tolerance in PDF points (`ingest.py::_cluster_edges`).
const CLUSTER_TOLERANCE: f64 = 1.0;
/// Rectangles with a thinner side are rules, not filled boxes.
const THIN_RECT: f64 = 3.0;
/// Share of a row band/column band a divider must cover to count as present.
const COVERAGE_MIN: f64 = 0.6;
/// Characters within this distance outside a cell still belong to it.
const CELL_PAD: f64 = 1.0;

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
        let top = self.row_edges[row];
        let bottom = self.row_edges[row + 1];
        let height = bottom - top;
        if height <= 0.0 {
            return true;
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
                if prim.stroke_color.is_empty() || (width <= 0.5 && height <= 0.5) {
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
                let stroked = !prim.stroke_color.is_empty();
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
            GraphicKind::Curve => {}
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
                    CLUSTER_TOLERANCE,
                )
            {
                dsu.union(nh + i, nh + j);
            }
        }
    }
    for (hi, h) in horizontal.iter().enumerate() {
        for (vi, v) in vertical.iter().enumerate() {
            if v.x >= h.x0 - CLUSTER_TOLERANCE
                && v.x <= h.x1 + CLUSTER_TOLERANCE
                && h.y >= v.y0 - CLUSTER_TOLERANCE
                && h.y <= v.y1 + CLUSTER_TOLERANCE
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
    if row_edges.len() < 2 || col_edges.len() < 2 {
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

fn cell_fill(bbox: BBox, fills: &[(BBox, String)]) -> String {
    let area = ((bbox[2] - bbox[0]) * (bbox[3] - bbox[1])).max(1.0);
    for (fill_bbox, color) in fills {
        let overlap_x = (bbox[2].min(fill_bbox[2]) - bbox[0].max(fill_bbox[0])).max(0.0);
        let overlap_y = (bbox[3].min(fill_bbox[3]) - bbox[1].max(fill_bbox[1])).max(0.0);
        if overlap_x * overlap_y >= COVERAGE_MIN * area {
            return color.clone();
        }
    }
    String::new()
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
                if prim.stroke_color.is_empty() {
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
                if prim.stroke_color.is_empty() {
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
                if prim.stroke_color.is_empty() {
                    continue;
                }
                colors.push(prim.stroke_color.clone());
                if prim.stroke_width.is_finite() && prim.stroke_width > 0.0 {
                    widths.push(prim.stroke_width);
                }
            }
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

/// Port of `ingest.py::_cell_alignment`.
fn cell_alignment(chars: &[&PdfChar], bbox: BBox) -> String {
    if chars.is_empty() {
        return String::new();
    }
    let [x0, _top, x1, _bottom] = bbox;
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
/// layout: glyph centres share one x position and advance vertically in the
/// content stream. Content order bottom-to-top is 90 degrees (bottom-to-top in
/// the model), top-to-bottom is 270.
fn cell_rotation(chars: &[&PdfChar], font_size: f64) -> f64 {
    if chars.len() < 2 {
        return 0.0;
    }
    let size = if font_size > 0.0 { font_size } else { 10.0 };
    let xs: Vec<f64> = chars
        .iter()
        .map(|ch| (ch.bbox[0] + ch.bbox[2]) / 2.0)
        .collect();
    let ys: Vec<f64> = chars
        .iter()
        .map(|ch| (ch.bbox[1] + ch.bbox[3]) / 2.0)
        .collect();
    let mean_x = xs.iter().sum::<f64>() / xs.len() as f64;
    let max_dx = xs.iter().map(|x| (x - mean_x).abs()).fold(0.0, f64::max);
    if max_dx > (0.35 * size).max(1.0) {
        return 0.0;
    }
    let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if max_y - min_y <= max_x - min_x {
        return 0.0;
    }
    let mut sign = 0.0_f64;
    for pair in ys.windows(2) {
        let delta = pair[1] - pair[0];
        if delta.abs() < 0.15 * size || delta.abs() > 2.0 * size {
            return 0.0;
        }
        if sign == 0.0 {
            sign = delta.signum();
        } else if delta.signum() != sign {
            return 0.0;
        }
    }
    if sign < 0.0 {
        90.0
    } else {
        270.0
    }
}

/// Build one reading-order line for a rotated cell.
///
/// `lines_from_chars` skips rotated glyphs (vertical margin text is not body
/// text), so stacked table headers would otherwise lose their text. Their PDF
/// content order is already the cell's reading order.
fn rotated_cell_line(
    cell_chars: &[PdfChar],
    text_chars: &[&PdfChar],
    font_size: f64,
) -> Option<TextLine> {
    let mut raw = String::new();
    for ch in cell_chars {
        if is_text_char(ch) {
            raw.extend(ch.text.chars().filter(|c| !c.is_control()));
        } else if ch.text.chars().all(char::is_whitespace) && !raw.is_empty() && !raw.ends_with(' ')
        {
            raw.push(' ');
        }
    }
    let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() || text_chars.is_empty() {
        return None;
    }
    let bbox = [
        text_chars
            .iter()
            .map(|ch| ch.bbox[0])
            .fold(f64::INFINITY, f64::min),
        text_chars
            .iter()
            .map(|ch| ch.bbox[1])
            .fold(f64::INFINITY, f64::min),
        text_chars
            .iter()
            .map(|ch| ch.bbox[2])
            .fold(f64::NEG_INFINITY, f64::max),
        text_chars
            .iter()
            .map(|ch| ch.bbox[3])
            .fold(f64::NEG_INFINITY, f64::max),
    ];
    let names: Vec<String> = text_chars
        .iter()
        .map(|ch| clean_font_name(&ch.font_name))
        .collect();
    let font_name = dominant(&names);
    let colors: Vec<String> = text_chars.iter().map(|ch| ch.color.clone()).collect();
    let color = dominant(&colors);
    let total = text_chars.len();
    let bold = text_chars
        .iter()
        .filter(|ch| ch.bold || is_bold_font(&ch.font_name))
        .count()
        * 2
        > total;
    let italic = text_chars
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
    let rotation = cell_rotation(&text_chars, font_size);
    // Vertical header cells contain rotated glyphs, which the body line
    // builder intentionally skips. Build their single reading-order line
    // before any early return so text, runs and rotation all survive.
    let lines = if rotation != 0.0 || text_chars.iter().any(|ch| ch.rotated) {
        rotated_cell_line(&cell_chars, &text_chars, font_size)
            .map(|line| vec![line])
            .unwrap_or_else(|| lines_from_chars(&cell_chars))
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

    cell.align = cell_alignment(&text_chars, bbox);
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
}

/// Extract tables drawn as vector grids on one page.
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
    if primitives.is_empty() {
        return Vec::new();
    }
    let (horizontal, vertical) = collect_segments(primitives);
    if horizontal.is_empty() || vertical.is_empty() {
        return Vec::new();
    }
    let fills = collect_fills(primitives);
    let components = connected_components(&horizontal, &vertical);

    let mut blocks = Vec::new();
    for component in &components {
        let Some(grid) = grid_from_component(component, &horizontal, &vertical) else {
            continue;
        };
        let n_rows = grid.n_rows();
        let n_cols = grid.n_cols();
        if n_rows == 0 || n_cols == 0 {
            continue;
        }

        let mut cells: Vec<Vec<Option<TableCell>>> = vec![vec![None; n_cols]; n_rows];
        let mut covered = vec![vec![false; n_cols]; n_rows];

        for row in 0..n_rows {
            for col in 0..n_cols {
                if covered[row][col] {
                    continue;
                }
                let mut col_end = col + 1;
                while col_end < n_cols
                    && !grid.vertical_present(row, col_end)
                    && !covered[row][col_end]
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
                    if !grid.vertical_present(row_end, col)
                        || !grid.vertical_present(row_end, col_end)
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
                    fill: cell_fill(cell_bbox, &fills),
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
            continue;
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
        blocks.push(block);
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
