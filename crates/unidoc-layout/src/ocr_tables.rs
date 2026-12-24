//! Raster table grids on rendered pages and scans.
//!
//! Port of PdfToAll `ocr_layout.py::detect_table_grids` and `_grid_to_table`
//! without OpenCV: binarize luma, isolate long horizontal runs and thin
//! vertical runs bridged across horizontal rules, connect crossing rules into
//! grid components, derive row/column edges (thick filled bands such as dark
//! header rows yield their two boundary edges instead of a single centre),
//! detect merged cells from missing internal rules, and assign OCR lines to
//! styled [`Table`] cells.

use std::collections::{BTreeMap, HashSet};

use image::{Rgb, RgbImage};
use unidoc_model::{BBox, Block, BlockKind, Table, TableCell, TextRun};

use crate::ocr_layout::{
    estimate_line_style, line_rotation, LineStyle, OcrLayoutContext, OcrLineInput, RectMap,
};

/// Luma below which a pixel counts as dark ink.
const INK_LUMA: f64 = 180.0;
/// Minimum rule length in pixels (also applies on tiny images).
const MIN_RULE_LEN: usize = 20;
/// Rule kernels are `long_side / RULE_LEN_DIVISOR` pixels long.
const RULE_LEN_DIVISOR: f64 = 40.0;
/// Bands thicker than this are filled areas (for example a header fill), not rules.
const THICK_BAND_MAX: usize = 6;
/// Horizontal ink runs up to this length are thin enough to be a vertical rule.
const THIN_HORIZONTAL_MAX: usize = 6;
/// Vertical rule candidates may bridge this many non-thin rows (horizontal rule crossings).
const VERTICAL_BRIDGE_GAP: usize = 4;
/// Minimum grid width/height in pixels.
const MIN_GRID_SIDE: f64 = 20.0;
const H_BAND_THRESHOLD: f64 = 0.18;
const V_BAND_THRESHOLD: f64 = 0.08;
/// Share of a row/column band a divider must cover to count as present.
const COVERAGE_MIN: f64 = 0.6;
/// OCR line centres within this many pixels outside the grid still belong to it.
const CELL_MARGIN: f64 = 2.0;
/// Pixel tolerance when probing rule pixels around a grid edge.
const RULE_PROBE_TOL: i64 = 3;
/// Pixel margin inside a cell band away from the boundary rules.
const BAND_MARGIN: f64 = 2.0;
/// Default cell padding in PDF points.
const PAD_DEFAULT: f64 = 2.0;
/// Maximum padding estimated from text gaps, in PDF points.
const PAD_MAX: f64 = 12.0;
/// Default border width in PDF points.
const DEFAULT_BORDER_WIDTH: f64 = 0.75;
const FONT_NAME: &str = "Arial";
/// RU/EN header vocabulary for first-row detection on rule grids.
const HEADER_TOKENS: &[&str] = &[
    "фи участ",
    "образовательн",
    "руководител",
    "место",
    "№",
    "наименован",
    "количеств",
    "кол-во",
    "сумма",
    "дата",
    "итого",
    "примечан",
    "подпис",
    "должност",
    "таблиц",
    "table",
    "name",
    "qty",
    "quantity",
    "amount",
    "total",
    "date",
    "signature",
    "notes",
    "description",
    "value",
];

/// One table grid detected on a raster image, in pixel coordinates
/// (top-left origin).
#[derive(Debug, Clone)]
pub struct RasterGrid {
    /// Grid bounding box `[x0, top, x1, bottom]` in pixels.
    pub bbox: BBox,
    /// Vertical rule positions (column edges) in pixels, left to right.
    pub col_edges: Vec<f64>,
    /// Horizontal rule positions (row edges) in pixels, top to bottom.
    pub row_edges: Vec<f64>,
}

#[derive(Debug, Clone, Default)]
struct GridInfo {
    bbox: BBox,
    col_edges: Vec<f64>,
    row_edges: Vec<f64>,
    /// Fill colour `#RRGGBB` for rows drawn as thick filled bands.
    row_fills: Vec<Option<String>>,
    border_color: String,
    /// Median thin rule thickness in pixels (0 when none).
    border_thickness: f64,
}

struct Masks {
    width: usize,
    height: usize,
    h_line: Vec<bool>,
    v_line: Vec<bool>,
}

struct Analysis {
    masks: Masks,
    grids: Vec<GridInfo>,
}

struct Component {
    pixels: Vec<(usize, usize)>,
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn round_bbox(bbox: BBox) -> BBox {
    [
        round2(bbox[0]),
        round2(bbox[1]),
        round2(bbox[2]),
        round2(bbox[3]),
    ]
}

fn pixel_luma(pixel: &Rgb<u8>) -> f64 {
    0.299 * f64::from(pixel[0]) + 0.587 * f64::from(pixel[1]) + 0.114 * f64::from(pixel[2])
}

fn hex_color(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// Median of non-empty values sorted with `total_cmp`; empty yields `0.0`.
fn median_f64(mut values: Vec<f64>) -> f64 {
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

fn median_rgb(samples: &[[u8; 3]]) -> Option<[u8; 3]> {
    if samples.is_empty() {
        return None;
    }
    let median_channel = |channel: usize| -> u8 {
        let mut values: Vec<u8> = samples.iter().map(|rgb| rgb[channel]).collect();
        values.sort_unstable();
        values[values.len() / 2]
    };
    Some([median_channel(0), median_channel(1), median_channel(2)])
}

/// Collapse runs of whitespace into single spaces (the Python `" ".join(split())`).
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Horizontal runs of at least `min_len` ink pixels, plus the mask of ink
/// pixels belonging to horizontal runs short enough to be a vertical stroke.
fn build_horizontal_masks(
    ink: &[bool],
    width: usize,
    height: usize,
    min_len: usize,
) -> (Vec<bool>, Vec<bool>) {
    let mut h_line = vec![false; width * height];
    let mut thin = vec![false; width * height];
    for y in 0..height {
        let base = y * width;
        let mut x = 0;
        while x < width {
            if !ink[base + x] {
                x += 1;
                continue;
            }
            let start = x;
            while x < width && ink[base + x] {
                x += 1;
            }
            let len = x - start;
            if len >= min_len {
                h_line[base + start..base + x].fill(true);
            }
            if len <= THIN_HORIZONTAL_MAX {
                thin[base + start..base + x].fill(true);
            }
        }
    }
    (h_line, thin)
}

fn flush_vertical_group(
    group: &mut Vec<usize>,
    v_line: &mut [bool],
    width: usize,
    x: usize,
    min_len: usize,
) {
    if let (Some(&first), Some(&last)) = (group.first(), group.last()) {
        if last + 1 - first >= min_len {
            for &y in group.iter() {
                v_line[y * width + x] = true;
            }
        }
    }
    group.clear();
}

/// Vertical runs of thin ink pixels at least `min_len` long, bridging small
/// gaps left where horizontal rules cross them.
fn bridge_vertical_lines(thin: &[bool], width: usize, height: usize, min_len: usize) -> Vec<bool> {
    let mut v_line = vec![false; width * height];
    let mut group: Vec<usize> = Vec::new();
    for x in 0..width {
        group.clear();
        for y in 0..height {
            if !thin[y * width + x] {
                continue;
            }
            if let Some(&last) = group.last() {
                if y > last + VERTICAL_BRIDGE_GAP + 1 {
                    flush_vertical_group(&mut group, &mut v_line, width, x, min_len);
                }
            }
            group.push(y);
        }
        flush_vertical_group(&mut group, &mut v_line, width, x, min_len);
    }
    v_line
}

fn build_masks(image: &RgbImage) -> Option<Masks> {
    let (width, height) = image.dimensions();
    let width = width as usize;
    let height = height as usize;
    if width < MIN_RULE_LEN || height < MIN_RULE_LEN {
        return None;
    }
    let min_len =
        ((width.max(height) as f64 / RULE_LEN_DIVISOR).round() as usize).max(MIN_RULE_LEN);
    let mut ink = vec![false; width * height];
    for (pixel, slot) in image.pixels().zip(ink.iter_mut()) {
        *slot = pixel_luma(pixel) < INK_LUMA;
    }
    let (h_line, thin) = build_horizontal_masks(&ink, width, height, min_len);
    let v_line = bridge_vertical_lines(&thin, width, height, min_len);
    Some(Masks {
        width,
        height,
        h_line,
        v_line,
    })
}

/// Connected components of the combined rule masks; pixels within Chebyshev
/// distance 2 of each other belong to the same component (the 5×5 dilation
/// that joins crossings and tiny anti-aliasing gaps in the OpenCV path).
fn line_components(masks: &Masks) -> Vec<Component> {
    let width = masks.width;
    let height = masks.height;
    let is_line = |index: usize| masks.h_line[index] || masks.v_line[index];
    let mut labels = vec![u32::MAX; width * height];
    let mut components: Vec<Component> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let start = y * width + x;
            if labels[start] != u32::MAX || !is_line(start) {
                continue;
            }
            let id = components.len() as u32;
            labels[start] = id;
            stack.push((x, y));
            let mut pixels = Vec::new();
            while let Some((cx, cy)) = stack.pop() {
                pixels.push((cx, cy));
                for dy in -2i64..=2 {
                    for dx in -2i64..=2 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = cx as i64 + dx;
                        let ny = cy as i64 + dy;
                        if nx < 0 || ny < 0 || nx >= width as i64 || ny >= height as i64 {
                            continue;
                        }
                        let neighbor = ny as usize * width + nx as usize;
                        if labels[neighbor] == u32::MAX && is_line(neighbor) {
                            labels[neighbor] = id;
                            stack.push((nx as usize, ny as usize));
                        }
                    }
                }
            }
            components.push(Component { pixels });
        }
    }
    components
}

/// Group projection indices above `threshold` into inclusive ranges, merging
/// neighbours no more than `gap` apart.
fn projection_bands(projection: &[f64], threshold: f64, gap: usize) -> Vec<(usize, usize)> {
    let mut bands: Vec<(usize, usize)> = Vec::new();
    for (index, &value) in projection.iter().enumerate() {
        if value <= threshold {
            continue;
        }
        match bands.last_mut() {
            Some((_, end)) if index <= *end + gap => *end = index,
            _ => bands.push((index, index)),
        }
    }
    bands
}

fn merge_close_edges(mut edges: Vec<f64>, tolerance: f64) -> Vec<f64> {
    edges.sort_by(|a, b| a.total_cmp(b));
    let mut merged: Vec<f64> = Vec::with_capacity(edges.len());
    for edge in edges {
        match merged.last_mut() {
            Some(last) if edge - *last <= tolerance => *last = (*last + edge) / 2.0,
            _ => merged.push(edge),
        }
    }
    merged
}

fn weighted_center(projection: &[f64], start: usize, end: usize, offset: usize) -> f64 {
    let mut weight = 0.0;
    let mut moment = 0.0;
    for (index, &value) in projection.iter().enumerate().take(end + 1).skip(start) {
        weight += value;
        moment += index as f64 * value;
    }
    let centroid = if weight > 0.0 {
        moment / weight
    } else {
        (start + end) as f64 / 2.0
    };
    offset as f64 + centroid
}

fn analyze_component(image: &RgbImage, masks: &Masks, component: &Component) -> Option<GridInfo> {
    let width = masks.width;
    let mut x0 = usize::MAX;
    let mut x1 = 0usize;
    let mut y0 = usize::MAX;
    let mut y1 = 0usize;
    for &(x, y) in &component.pixels {
        x0 = x0.min(x);
        x1 = x1.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
    }
    let cw = x1 - x0 + 1;
    let ch = y1 - y0 + 1;
    if cw < MIN_RULE_LEN || ch < MIN_RULE_LEN {
        return None;
    }

    let mut h_counts = vec![0u32; ch];
    let mut v_counts = vec![0u32; cw];
    for &(x, y) in &component.pixels {
        let index = y * width + x;
        if masks.h_line[index] {
            h_counts[y - y0] += 1;
        }
        if masks.v_line[index] {
            v_counts[x - x0] += 1;
        }
    }
    let h_proj: Vec<f64> = h_counts
        .iter()
        .map(|&count| f64::from(count) / cw as f64)
        .collect();
    let v_proj: Vec<f64> = v_counts
        .iter()
        .map(|&count| f64::from(count) / ch as f64)
        .collect();

    let h_gap = ((cw as f64 * 0.006).round() as usize).max(3);
    let h_bands = projection_bands(&h_proj, H_BAND_THRESHOLD, h_gap);
    if h_bands.is_empty() {
        return None;
    }

    let mut row_edges: Vec<f64> = Vec::new();
    let mut thin_row_mask = vec![false; ch];
    let mut thicknesses: Vec<f64> = Vec::new();
    let mut fill_bands: Vec<(f64, f64, String)> = Vec::new();
    for &(start, end) in &h_bands {
        let thickness = end - start + 1;
        if thickness <= THICK_BAND_MAX {
            row_edges.push(weighted_center(&h_proj, start, end, y0));
            for slot in thin_row_mask.iter_mut().take(end + 1).skip(start) {
                *slot = true;
            }
            thicknesses.push(thickness as f64);
        } else {
            // A thick horizontal band is a filled area (for example a dark
            // table header): its top and bottom boundaries are the rules,
            // not its centre, so both rows survive as edges.
            let top = y0 + start;
            let bottom = y0 + end;
            row_edges.push(top as f64);
            row_edges.push(bottom as f64);
            let mut samples: Vec<[u8; 3]> = Vec::new();
            for &(x, y) in &component.pixels {
                if y >= top && y <= bottom {
                    let pixel = image.get_pixel(x as u32, y as u32);
                    samples.push([pixel[0], pixel[1], pixel[2]]);
                }
            }
            let color = median_rgb(&samples).map(hex_color).unwrap_or_default();
            fill_bands.push((top as f64, bottom as f64, color));
        }
    }
    let row_edges = merge_close_edges(row_edges, 2.0);
    if row_edges.len() < 3 {
        return None;
    }
    let n_rows = row_edges.len() - 1;
    let mut row_fills: Vec<Option<String>> = vec![None; n_rows];
    for (top, bottom, color) in fill_bands {
        for (row, fill) in row_fills.iter_mut().enumerate() {
            if (row_edges[row] - top).abs() <= 1.5 && (row_edges[row + 1] - bottom).abs() <= 1.5 {
                *fill = Some(color.clone());
                break;
            }
        }
    }

    let v_gap = ((cw as f64 * 0.002).round() as usize).max(2);
    let v_bands = projection_bands(&v_proj, V_BAND_THRESHOLD, v_gap);
    if v_bands.is_empty() {
        return None;
    }
    let mut thin_col_mask = vec![false; cw];
    let mut centers: Vec<f64> = Vec::with_capacity(v_bands.len());
    for &(start, end) in &v_bands {
        centers.push(weighted_center(&v_proj, start, end, x0));
        for slot in thin_col_mask.iter_mut().take(end + 1).skip(start) {
            *slot = true;
        }
        thicknesses.push((end - start + 1) as f64);
    }
    let merge_gap = ((cw as f64 * 0.022).round() as usize).max(4) as f64;
    let mut col_edges: Vec<f64> = Vec::new();
    for center in centers {
        match col_edges.last_mut() {
            Some(last) if center - *last <= merge_gap => *last = (*last + center) / 2.0,
            _ => col_edges.push(center),
        }
    }
    if col_edges.len() < 3 {
        return None;
    }

    let left = col_edges[0];
    let right = *col_edges.last().unwrap();
    let top = row_edges[0];
    let bottom = *row_edges.last().unwrap();
    if right - left < MIN_GRID_SIDE || bottom - top < MIN_GRID_SIDE {
        return None;
    }

    let mut samples: Vec<[u8; 3]> = Vec::new();
    for &(x, y) in &component.pixels {
        let index = y * width + x;
        let on_row_rule = masks.h_line[index] && thin_row_mask[y - y0];
        let on_col_rule = masks.v_line[index] && thin_col_mask[x - x0];
        if on_row_rule || on_col_rule {
            let pixel = image.get_pixel(x as u32, y as u32);
            samples.push([pixel[0], pixel[1], pixel[2]]);
        }
    }
    let border_color = match median_rgb(&samples) {
        Some(rgb) => {
            let min = rgb[0].min(rgb[1]).min(rgb[2]);
            let max = rgb[0].max(rgb[1]).max(rgb[2]);
            if max - min <= 24 {
                "#000000".to_string()
            } else {
                hex_color(rgb)
            }
        }
        None => "#000000".to_string(),
    };

    Some(GridInfo {
        bbox: [left, top, right, bottom],
        col_edges,
        row_edges,
        row_fills,
        border_color,
        border_thickness: median_f64(thicknesses),
    })
}

fn analyze(image: &RgbImage) -> Option<Analysis> {
    let masks = build_masks(image)?;
    let mut grids: Vec<GridInfo> = Vec::new();
    for component in &line_components(&masks) {
        if let Some(grid) = analyze_component(image, &masks, component) {
            grids.push(grid);
        }
    }
    grids.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
            .then_with(|| a.bbox[3].total_cmp(&b.bbox[3]))
            .then_with(|| a.bbox[2].total_cmp(&b.bbox[2]))
    });
    Some(Analysis { masks, grids })
}

/// Detect table grids drawn or printed as rules on a raster page.
///
/// Returns grids sorted top-to-bottom, then left-to-right. Each grid needs at
/// least two rows and two columns (three rules per axis) and spans at least
/// 20×20 pixels; page frames, single rules and underlines are ignored.
pub fn detect_grids(image: &RgbImage) -> Vec<RasterGrid> {
    let Some(analysis) = analyze(image) else {
        return Vec::new();
    };
    analysis
        .grids
        .iter()
        .map(|grid| RasterGrid {
            bbox: grid.bbox,
            col_edges: grid.col_edges.clone(),
            row_edges: grid.row_edges.clone(),
        })
        .collect()
}

/// Clamp an inclusive pixel range to `[start + margin, end - margin]`, falling
/// back to the full band when the band is thinner than two margins.
fn sample_range(start: f64, end: f64, margin: f64, limit: usize) -> Option<(usize, usize)> {
    if limit == 0 || !start.is_finite() || !end.is_finite() || end <= start {
        return None;
    }
    let (mut low, mut high) = ((start + margin).ceil(), (end - margin).floor());
    if high < low {
        low = start.ceil();
        high = end.floor();
    }
    let max_index = limit as f64 - 1.0;
    let low = low.max(0.0).min(max_index) as usize;
    let high = high.max(0.0).min(max_index) as usize;
    (high >= low).then_some((low, high))
}

impl Masks {
    /// Fraction of rows `y0..=y1` having a vertical-rule pixel within
    /// `RULE_PROBE_TOL` pixels of `x`.
    fn vertical_rule_coverage(&self, y0: usize, y1: usize, x: f64) -> f64 {
        if y1 < y0 || y0 >= self.height {
            return 0.0;
        }
        let xc = x.round() as i64;
        let end = y1.min(self.height - 1);
        let mut total = 0usize;
        let mut covered = 0usize;
        for y in y0..=end {
            total += 1;
            for dx in -RULE_PROBE_TOL..=RULE_PROBE_TOL {
                let px = xc + dx;
                if px < 0 || px >= self.width as i64 {
                    continue;
                }
                if self.v_line[y * self.width + px as usize] {
                    covered += 1;
                    break;
                }
            }
        }
        if total == 0 {
            0.0
        } else {
            covered as f64 / total as f64
        }
    }

    /// Fraction of columns `x0..=x1` having a horizontal-rule pixel within
    /// `RULE_PROBE_TOL` pixels of `y`.
    fn horizontal_rule_coverage(&self, x0: usize, x1: usize, y: f64) -> f64 {
        if x1 < x0 || x0 >= self.width {
            return 0.0;
        }
        let yc = y.round() as i64;
        let end = x1.min(self.width - 1);
        let mut total = 0usize;
        let mut covered = 0usize;
        for x in x0..=end {
            total += 1;
            for dy in -RULE_PROBE_TOL..=RULE_PROBE_TOL {
                let py = yc + dy;
                if py < 0 || py >= self.height as i64 {
                    continue;
                }
                if self.h_line[py as usize * self.width + x] {
                    covered += 1;
                    break;
                }
            }
        }
        if total == 0 {
            0.0
        } else {
            covered as f64 / total as f64
        }
    }
}

/// True when internal column boundary `edge` is drawn across row band `row`.
/// Filled row bands hide any divider, so their splits are treated as present.
fn vertical_rule_present(
    grid: &GridInfo,
    masks: &Masks,
    row: usize,
    edge: usize,
    n_cols: usize,
) -> bool {
    if edge == 0 || edge >= n_cols {
        return true;
    }
    if grid.row_fills.get(row).is_some_and(Option::is_some) {
        return true;
    }
    let Some((y0, y1)) = sample_range(
        grid.row_edges[row],
        grid.row_edges[row + 1],
        BAND_MARGIN,
        masks.height,
    ) else {
        return true;
    };
    masks.vertical_rule_coverage(y0, y1, grid.col_edges[edge]) >= COVERAGE_MIN
}

/// Share of the x range `[x0, x1]` covered by the internal horizontal rule
/// `edge`; `1.0` for the outer top/bottom boundary.
fn horizontal_rule_span(grid: &GridInfo, masks: &Masks, edge: usize, x0: f64, x1: f64) -> f64 {
    if edge == 0 || edge >= grid.row_edges.len() - 1 {
        return 1.0;
    }
    let Some((xs, xe)) = sample_range(x0, x1, BAND_MARGIN, masks.width) else {
        return 1.0;
    };
    masks.horizontal_rule_coverage(xs, xe, grid.row_edges[edge])
}

struct CellContent {
    text: String,
    runs: Vec<TextRun>,
    style: Option<LineStyle>,
    font_size: f64,
    has_items: bool,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
    /// Dominant vertical text rotation (`0`/`90`/`270`) of the cell's lines.
    rotation: f64,
}

fn is_vertical_rotation(rotation: f64) -> bool {
    (rotation - 90.0).abs() <= 5.0 || (rotation - 270.0).abs() <= 5.0
}

/// For vertical text the glyph height is across the line's bbox width, not
/// its (long) reading-direction height.
fn rotated_font_size(pixel_bbox: BBox, map: &RectMap) -> Option<f64> {
    let width = pixel_bbox[2] - pixel_bbox[0];
    if !width.is_finite() || width <= 0.0 || !map.sx.is_finite() || map.sx <= 0.0 {
        return None;
    }
    Some(round1(width * map.sx / 0.9))
}

fn build_cell_content(
    lines: &[OcrLineInput],
    items: &[usize],
    image: &RgbImage,
    ctx: &OcrLayoutContext<'_>,
) -> CellContent {
    struct Piece {
        index: usize,
        text: String,
        center_y: f64,
        x0: f64,
    }
    let pieces: Vec<Piece> = items
        .iter()
        .filter_map(|&index| {
            let line = lines.get(index)?;
            let text = collapse_whitespace(&line.text);
            if text.is_empty() || !line.bbox.iter().all(|value| value.is_finite()) {
                return None;
            }
            Some(Piece {
                index,
                text,
                center_y: (line.bbox[1] + line.bbox[3]) / 2.0,
                x0: line.bbox[0],
            })
        })
        .collect();
    let empty = CellContent {
        text: String::new(),
        runs: Vec::new(),
        style: None,
        font_size: 0.0,
        has_items: false,
        min_x: 0.0,
        max_x: 0.0,
        min_y: 0.0,
        max_y: 0.0,
        rotation: 0.0,
    };
    if pieces.is_empty() {
        return empty;
    }

    let heights: Vec<f64> = pieces
        .iter()
        .map(|piece| {
            let bbox = lines[piece.index].bbox;
            (bbox[3] - bbox[1]).max(1.0)
        })
        .collect();
    let row_tol = (median_f64(heights) * 0.42).max(2.5);
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by(|&a, &b| {
        pieces[a]
            .center_y
            .total_cmp(&pieces[b].center_y)
            .then_with(|| pieces[a].x0.total_cmp(&pieces[b].x0))
    });
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for position in order {
        let center = pieces[position].center_y;
        let same_row = rows.last().is_some_and(|row| {
            let last_center =
                row.iter().map(|&index| pieces[index].center_y).sum::<f64>() / row.len() as f64;
            (center - last_center).abs() <= row_tol
        });
        if same_row {
            if let Some(row) = rows.last_mut() {
                row.push(position);
            }
        } else {
            rows.push(vec![position]);
        }
    }

    let mut lines_out: Vec<String> = Vec::with_capacity(rows.len());
    let mut runs: Vec<TextRun> = Vec::new();
    let mut styles: Vec<LineStyle> = Vec::with_capacity(pieces.len());
    let mut rotations: Vec<(f64, usize)> = Vec::new();
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for mut row in rows {
        row.sort_by(|&a, &b| pieces[a].x0.total_cmp(&pieces[b].x0));
        let row_text: Vec<&str> = row
            .iter()
            .map(|&index| pieces[index].text.as_str())
            .collect();
        let joined = row_text.join(" ");
        if joined.trim().is_empty() {
            continue;
        }
        if !lines_out.is_empty() {
            runs.push(TextRun {
                text: "\n".to_string(),
                ..TextRun::default()
            });
        }
        lines_out.push(joined);
        for (column, &position) in row.iter().enumerate() {
            if column > 0 {
                runs.push(TextRun {
                    text: " ".to_string(),
                    ..TextRun::default()
                });
            }
            let piece = &pieces[position];
            let source_line = &lines[piece.index];
            let bbox = source_line.bbox;
            min_x = min_x.min(bbox[0]);
            min_y = min_y.min(bbox[1]);
            max_x = max_x.max(bbox[2]);
            max_y = max_y.max(bbox[3]);
            let rotation = line_rotation(source_line);
            if rotation != 0.0 {
                match rotations.iter_mut().find(|(value, _)| *value == rotation) {
                    Some(entry) => entry.1 += 1,
                    None => rotations.push((rotation, 1)),
                }
            }
            let mut style = estimate_line_style(image, bbox, &ctx.map);
            if is_vertical_rotation(rotation) {
                if let Some(size) = rotated_font_size(bbox, &ctx.map) {
                    style.font_size = size;
                }
            }
            runs.push(TextRun {
                text: piece.text.clone(),
                font_name: FONT_NAME.to_string(),
                font_size: style.font_size,
                bold: style.bold,
                italic: style.italic,
                underline: false,
                color: style.color.clone(),
            });
            styles.push(style);
        }
    }
    let font_size = round1(median_f64(
        styles.iter().map(|style| style.font_size).collect(),
    ));
    let mut rotation = 0.0;
    let mut rotation_count = 0usize;
    for (value, count) in rotations {
        if count > rotation_count {
            rotation = value;
            rotation_count = count;
        }
    }
    CellContent {
        text: lines_out.join("\n"),
        runs,
        style: styles.into_iter().next(),
        font_size,
        has_items: true,
        min_x,
        max_x,
        min_y,
        max_y,
        rotation,
    }
}

struct CellEntry {
    row: usize,
    col: usize,
    row_end: usize,
    col_end: usize,
    bbox: BBox,
    text: String,
    runs: Vec<TextRun>,
    color: String,
    font_size: f64,
    bold: bool,
    italic: bool,
    align: String,
    pad_left: f64,
    pad_right: f64,
    pad_top: f64,
    pad_bottom: f64,
    left_gap: f64,
    right_gap: f64,
    fill: String,
    rotation: f64,
}

fn build_table(
    image: &RgbImage,
    masks: &Masks,
    grid: &GridInfo,
    lines: &[OcrLineInput],
    ctx: &OcrLayoutContext<'_>,
    consumed: &mut [bool],
) -> Option<Block> {
    let n_rows = grid.row_edges.len().checked_sub(1)?;
    let n_cols = grid.col_edges.len().checked_sub(1)?;
    if n_rows == 0 || n_cols == 0 {
        return None;
    }
    let scale_x = if ctx.map.sx.is_finite() && ctx.map.sx > 0.0 {
        ctx.map.sx
    } else {
        1.0
    };
    let scale_y = if ctx.map.sy.is_finite() && ctx.map.sy > 0.0 {
        ctx.map.sy
    } else {
        1.0
    };

    // Assign OCR lines whose centre falls inside the grid to raw (row, column)
    // slots. A line wider than one column lands in the column with the largest
    // overlap; merged cells gather the slots they span later.
    let mut slots: Vec<Vec<Vec<usize>>> = vec![vec![Vec::new(); n_cols]; n_rows];
    let grid_left = grid.col_edges[0];
    let grid_right = grid.col_edges[n_cols];
    let grid_top = grid.row_edges[0];
    let grid_bottom = grid.row_edges[n_rows];
    for (index, line) in lines.iter().enumerate() {
        if consumed[index] || collapse_whitespace(&line.text).is_empty() {
            continue;
        }
        let bbox = line.bbox;
        if !bbox.iter().all(|value| value.is_finite()) {
            continue;
        }
        let cx = (bbox[0] + bbox[2]) / 2.0;
        let cy = (bbox[1] + bbox[3]) / 2.0;
        if cx < grid_left - CELL_MARGIN
            || cx > grid_right + CELL_MARGIN
            || cy < grid_top - CELL_MARGIN
            || cy > grid_bottom + CELL_MARGIN
        {
            continue;
        }
        let mut row = n_rows - 1;
        for r in 0..n_rows {
            if cy >= grid.row_edges[r] - CELL_MARGIN && cy <= grid.row_edges[r + 1] + CELL_MARGIN {
                row = r;
                break;
            }
        }
        let mut col = 0;
        let mut best_overlap = -1.0_f64;
        for c in 0..n_cols {
            let overlap =
                (bbox[2].min(grid.col_edges[c + 1]) - bbox[0].max(grid.col_edges[c])).max(0.0);
            if overlap > best_overlap {
                best_overlap = overlap;
                col = c;
            }
        }
        slots[row][col].push(index);
        consumed[index] = true;
    }

    let mut entries: Vec<CellEntry> = Vec::new();
    let mut row_text: Vec<Vec<String>> = vec![vec![String::new(); n_cols]; n_rows];
    let mut covered = vec![vec![false; n_cols]; n_rows];
    let mut column_gaps: BTreeMap<usize, Vec<(usize, f64, f64)>> = BTreeMap::new();

    for row in 0..n_rows {
        for col in 0..n_cols {
            if covered[row][col] {
                continue;
            }
            let mut col_end = col + 1;
            while col_end < n_cols
                && !vertical_rule_present(grid, masks, row, col_end, n_cols)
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
                if horizontal_rule_span(grid, masks, row_end, cell_x0, cell_x1) >= COVERAGE_MIN {
                    break;
                }
                if !vertical_rule_present(grid, masks, row_end, col, n_cols)
                    || !vertical_rule_present(grid, masks, row_end, col_end, n_cols)
                {
                    break;
                }
                row_end += 1;
            }
            let cell_y0 = grid.row_edges[row];
            let cell_y1 = grid.row_edges[row_end];
            let bbox_px = [cell_x0, cell_y0, cell_x1, cell_y1];
            let width_px = (cell_x1 - cell_x0).max(1.0);
            let colspan = col_end - col;
            let is_full_span = colspan == n_cols;

            let mut items: Vec<usize> = Vec::new();
            for row_slots in slots.iter().take(row_end).skip(row) {
                for cell_slots in row_slots.iter().take(col_end).skip(col) {
                    items.extend(cell_slots.iter().copied());
                }
            }
            let content = build_cell_content(lines, &items, image, ctx);
            let (raw_align, pad_left, pad_right, left_gap, right_gap) = if content.has_items {
                let left_gap = (content.min_x - cell_x0).max(0.0);
                let right_gap = (cell_x1 - content.max_x).max(0.0);
                if (left_gap - right_gap).abs() <= (width_px * 0.12).max(4.0) {
                    ("center", PAD_DEFAULT, PAD_DEFAULT, left_gap, right_gap)
                } else if right_gap <= (width_px * 0.06).max(4.0) {
                    (
                        "right",
                        PAD_DEFAULT,
                        (right_gap * scale_x).min(PAD_MAX),
                        left_gap,
                        right_gap,
                    )
                } else {
                    (
                        "left",
                        (left_gap * scale_x).min(PAD_MAX),
                        PAD_DEFAULT,
                        left_gap,
                        right_gap,
                    )
                }
            } else {
                ("left", PAD_DEFAULT, PAD_DEFAULT, 0.0, 0.0)
            };
            let (pad_top, pad_bottom) = if content.has_items {
                (
                    ((content.min_y - cell_y0).max(0.0) * scale_y).min(PAD_MAX),
                    ((cell_y1 - content.max_y).max(0.0) * scale_y).min(PAD_MAX),
                )
            } else {
                (0.0, 0.0)
            };
            if content.has_items && colspan == 1 && !is_full_span {
                column_gaps.entry(col).or_default().push((
                    row,
                    left_gap / width_px,
                    right_gap / width_px,
                ));
            }
            if !content.text.is_empty() {
                row_text[row][col] = content.text.clone();
            }
            let fill = grid
                .row_fills
                .get(row)
                .and_then(Clone::clone)
                .unwrap_or_default();
            entries.push(CellEntry {
                row,
                col,
                row_end,
                col_end,
                bbox: bbox_px,
                text: content.text,
                runs: content.runs,
                color: content
                    .style
                    .as_ref()
                    .map(|style| style.color.clone())
                    .unwrap_or_default(),
                font_size: content.font_size,
                bold: content.style.as_ref().is_some_and(|style| style.bold),
                italic: content.style.as_ref().is_some_and(|style| style.italic),
                align: raw_align.to_string(),
                pad_left,
                pad_right,
                pad_top,
                pad_bottom,
                left_gap,
                right_gap,
                fill,
                rotation: content.rotation,
            });
            for (rr, row_covered) in covered.iter_mut().enumerate().take(row_end).skip(row) {
                for (cc, slot) in row_covered.iter_mut().enumerate().take(col_end).skip(col) {
                    if rr != row || cc != col {
                        *slot = true;
                    }
                }
            }
        }
    }

    // Header row detection mirrors `_grid_to_table`: a filled first row or
    // header vocabulary marks row 0 as a header (continuation tables may
    // start with data rows, so row 0 is not assumed blindly).
    let mut header_rows: HashSet<usize> = HashSet::new();
    if !row_text.is_empty() {
        let first = row_text[0].join(" ").to_lowercase();
        let hits = HEADER_TOKENS
            .iter()
            .filter(|token| first.contains(**token))
            .count();
        if hits >= 2
            || first.contains('№')
            || first.starts_with("таблица")
            || first.starts_with("table")
            || grid.row_fills.first().is_some_and(Option::is_some)
        {
            header_rows.insert(0);
        }
    }

    // One alignment per body column from median left/right gaps; header and
    // full-span rows stay centred like the source tables.
    let mut column_align: BTreeMap<usize, String> = BTreeMap::new();
    for (col, gaps) in &column_gaps {
        let body: Vec<(f64, f64)> = gaps
            .iter()
            .filter(|(row, _, _)| !header_rows.contains(row))
            .map(|&(_, left, right)| (left, right))
            .collect();
        if body.len() < 2 {
            continue;
        }
        let left_med = median_f64(body.iter().map(|gap| gap.0).collect());
        let right_med = median_f64(body.iter().map(|gap| gap.1).collect());
        if left_med <= 0.09 && right_med >= left_med * 1.5 {
            column_align.insert(*col, "left".to_string());
        } else if right_med <= 0.09 && left_med >= right_med * 1.5 {
            column_align.insert(*col, "right".to_string());
        } else if (left_med - right_med).abs() <= 0.12 {
            column_align.insert(*col, "center".to_string());
        }
    }

    for entry in &mut entries {
        let colspan = entry.col_end - entry.col;
        let is_full_span = colspan == n_cols;
        let is_header = header_rows.contains(&entry.row) && !is_full_span;
        if is_header || is_full_span || colspan > 1 {
            entry.align = "center".to_string();
            entry.pad_left = PAD_DEFAULT;
            entry.pad_right = PAD_DEFAULT;
        } else if let Some(column) = column_align.get(&entry.col) {
            if !entry.text.trim().is_empty() {
                entry.align = column.clone();
                match column.as_str() {
                    "left" => {
                        entry.pad_left = (entry.left_gap * scale_x).min(PAD_MAX);
                        entry.pad_right = PAD_DEFAULT;
                    }
                    "right" => {
                        entry.pad_right = (entry.right_gap * scale_x).min(PAD_MAX);
                        entry.pad_left = PAD_DEFAULT;
                    }
                    _ => {
                        entry.pad_left = PAD_DEFAULT;
                        entry.pad_right = PAD_DEFAULT;
                    }
                }
            }
        }
    }

    let mut cells: Vec<Vec<Option<TableCell>>> = vec![vec![None; n_cols]; n_rows];
    for entry in entries {
        let row = entry.row;
        let col = entry.col;
        let rowspan = (entry.row_end - entry.row) as u32;
        let colspan = (entry.col_end - entry.col) as u32;
        let page_bbox = round_bbox(ctx.map.map_bbox(entry.bbox));
        cells[row][col] = Some(TableCell {
            text: entry.text,
            bbox: Some(page_bbox),
            rowspan,
            colspan,
            fill: entry.fill,
            color: entry.color,
            font_name: FONT_NAME.to_string(),
            font_size: entry.font_size,
            bold: entry.bold,
            italic: entry.italic,
            align: entry.align,
            pad_left: round2(entry.pad_left),
            pad_right: round2(entry.pad_right),
            pad_top: round2(entry.pad_top),
            pad_bottom: round2(entry.pad_bottom),
            rotation: entry.rotation,
            runs: entry.runs,
        });
    }

    let col_edges_pt: Vec<f64> = grid
        .col_edges
        .iter()
        .map(|&x| round2(ctx.map.ox + x * ctx.map.sx))
        .collect();
    let row_edges_pt: Vec<f64> = grid
        .row_edges
        .iter()
        .map(|&y| round2(ctx.map.oy + y * ctx.map.sy))
        .collect();
    let table_bbox = round_bbox(ctx.map.map_bbox(grid.bbox));
    let border_width = if grid.border_thickness > 0.0 && ctx.map.sx.is_finite() && ctx.map.sx > 0.0
    {
        round2((grid.border_thickness * ctx.map.sx).clamp(0.5, 1.0))
    } else {
        DEFAULT_BORDER_WIDTH
    };
    let table = Table {
        rows: row_text,
        bbox: Some(table_bbox),
        col_edges: col_edges_pt,
        row_edges: row_edges_pt,
        cells,
        border_color: grid.border_color.clone(),
        border_width,
    };
    let mut block = Block::new(BlockKind::Table, table_bbox);
    block.table = Some(table);
    Some(block)
}

/// Build `BlockKind::Table` blocks from raster grids on a page and consume
/// the OCR lines that fall inside them.
///
/// Each rule-drawn grid becomes one table; cells collect the OCR lines whose
/// centre lies in the cell, join them top-to-bottom with `\n`, and estimate
/// runs (`Arial`, colour, bold, italic, font size) per line from the image.
/// Missing internal dividers become `colspan`/`rowspan` with `None`
/// continuation slots; alignment and padding follow the column majority and
/// text gaps. Lines outside every grid are left untouched for
/// [`crate::ocr_layout::ocr_blocks`]. Returns the table blocks (top-to-bottom)
/// and ascending indices of consumed `lines`.
pub fn detect_raster_tables(
    image: &RgbImage,
    lines: &[OcrLineInput],
    ctx: &OcrLayoutContext<'_>,
) -> (Vec<Block>, Vec<usize>) {
    let Some(analysis) = analyze(image) else {
        return (Vec::new(), Vec::new());
    };
    let mut consumed = vec![false; lines.len()];
    let mut blocks: Vec<Block> = Vec::new();
    for grid in &analysis.grids {
        if let Some(block) = build_table(image, &analysis.masks, grid, lines, ctx, &mut consumed) {
            blocks.push(block);
        }
    }
    blocks.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
            .then_with(|| a.bbox[3].total_cmp(&b.bbox[3]))
            .then_with(|| a.bbox[2].total_cmp(&b.bbox[2]))
    });
    let used: Vec<usize> = consumed
        .iter()
        .enumerate()
        .filter_map(|(index, &used)| used.then_some(index))
        .collect();
    (blocks, used)
}
