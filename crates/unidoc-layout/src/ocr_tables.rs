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
use unidoc_model::{normalize_ocr_line_text, BBox, Block, BlockKind, Table, TableCell, TextRun};

use crate::ocr_layout::{
    estimate_line_style, estimate_line_style_on_fill, line_rotation, LineStyle, OcrLayoutContext,
    OcrLineInput, RectMap, FILL_POLARITY_MAX_LUMA,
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
/// RU/EN header vocabulary. Plain tokens match whole words only (so "date"
/// does not match "update" and "unit" does not match "United"); tokens with
/// a trailing `*` are explicit stems matched as word prefixes; tokens with
/// spaces, hyphens or symbols (`фи участ`, `кол-во`, `№`) match as phrases.
const HEADER_TOKENS: &[&str] = &[
    "фи участ",
    "образовательн*",
    "руководител*",
    "место",
    "№",
    "наименован*",
    "количеств*",
    "кол-во",
    "сумма",
    "дата",
    "итого",
    "примечан*",
    "подпис*",
    "должност*",
    "таблиц*",
    "table",
    "name",
    "names",
    "qty",
    "quantity",
    "amount",
    "total",
    "date",
    "signature",
    "notes",
    "description",
    "value",
    "values",
    // OCR borderless tables often have one- or two-word English/Russian
    // headers; these tokens also steer header centring and evidence checks.
    "region",
    "country",
    "city",
    "address",
    "phone",
    "email",
    "code",
    "item",
    "items",
    "product",
    "products",
    "price",
    "prices",
    "cost",
    "status",
    "type",
    "year",
    "month",
    "period",
    "number",
    "change",
    "revenue",
    "comment",
    "comments",
    "result",
    "results",
    "score",
    "unit",
    "units",
    "регион*",
    "страна",
    "город",
    "адрес",
    "телефон",
    "код",
    "товар",
    "продукт",
    "цена",
    "стоимост*",
    "статус",
    "тип",
    "вид",
    "год",
    "месяц",
    "период",
    "номер",
    "показател*",
    "значени*",
    "изменени*",
    "выручк*",
    "прибыл*",
    "коммент*",
    "название",
    "фио",
    "характеристик*",
    "единиц*",
];

/// Maximum words in one OCR line of a borderless table cell.
const BORDERLESS_MAX_CELL_WORDS: usize = 5;
/// Maximum characters in one OCR line of a borderless table cell.
const BORDERLESS_MAX_CELL_CHARS: usize = 42;
/// Maximum mean words per OCR line across a borderless table. Prose lines
/// average far more; short tables stay near one or two words per cell line.
const BORDERLESS_MAX_AVG_WORDS: f64 = 3.0;
/// Horizontal gap above which adjacent OCR lines of one visual row are
/// separate cells, as a factor of the page's median OCR line height.
const BORDERLESS_CELL_GAP_FACTOR: f64 = 0.9;
/// Minimum horizontal gap between adjacent column extents, as a factor of the
/// median OCR line height.
const BORDERLESS_COLUMN_GAP_FACTOR: f64 = 0.4;
/// Column edge alignment tolerance: factor of the median line height, clamped
/// to sensible pixel bounds (OCR boxes jitter by a few pixels).
const BORDERLESS_ALIGN_FACTOR: f64 = 0.35;
const BORDERLESS_ALIGN_MIN: f64 = 3.0;
const BORDERLESS_ALIGN_MAX: f64 = 12.0;
/// A single-cell row within this vertical gap (factor of median line height)
/// between two table rows joins the nearest cell as a wrapped continuation
/// line (tighter than the old 0.9 window to keep notes/footnotes out).
const BORDERLESS_CONTINUATION_GAP_FACTOR: f64 = 0.65;
/// Adjacent full rows closer than this factor are wrapped lines of the same
/// table row (all cells multi-line) rather than separate table rows.
const BORDERLESS_ROW_MERGE_GAP_FACTOR: f64 = 0.3;
/// Candidate rows further apart than this factor are not one table run.
const BORDERLESS_MAX_ROW_GAP_FACTOR: f64 = 5.0;
/// Minimal interval overlap ratio for an OCR cell to belong to a column.
const BORDERLESS_MATCH_RATIO: f64 = 0.5;
/// Row background is reported as a cell fill below this median luma, aligned
/// with the fill-seeded polarity limit in `ocr_layout`; visibly saturated
/// light fills up to [`BORDERLESS_FILL_LIGHT_LUMA`] are preserved as colour
/// but use normal dark-text polarity.
const BORDERLESS_FILL_MAX_LUMA: f64 = FILL_POLARITY_MAX_LUMA;
const BORDERLESS_FILL_CHROMA: f64 = 48.0;
const BORDERLESS_FILL_LIGHT_LUMA: f64 = 235.0;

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

fn is_cyrillic_letter(ch: char) -> bool {
    matches!(ch, 'А'..='я' | 'Ё' | 'ё')
}

/// Latin letters that OCR commonly substitutes for Cyrillic homoglyphs in
/// otherwise Cyrillic words (`Дiректор`, `МАOУ`).
fn cyrillic_homoglyph(ch: char) -> Option<char> {
    Some(match ch {
        'A' => 'А',
        'B' => 'В',
        'C' => 'С',
        'D' => 'Д',
        'E' => 'Е',
        'H' => 'Н',
        'I' => 'И',
        'K' => 'К',
        'M' => 'М',
        'N' => 'Н',
        'O' => 'О',
        'P' => 'Р',
        'T' => 'Т',
        'X' => 'Х',
        'Y' => 'У',
        'a' => 'а',
        'c' => 'с',
        'e' => 'е',
        'h' => 'н',
        'i' => 'и',
        'k' => 'к',
        'm' => 'м',
        'o' => 'о',
        'p' => 'р',
        'r' => 'р',
        't' => 'т',
        'x' => 'х',
        'y' => 'у',
        _ => return None,
    })
}

fn normalize_cyrillic_homoglyphs(text: &str) -> String {
    text.split_whitespace()
        .map(|token| {
            let cyrillic = token.chars().filter(|&ch| is_cyrillic_letter(ch)).count();
            let latin: Vec<char> = token
                .chars()
                .filter(|ch| ch.is_ascii_alphabetic())
                .collect();
            if cyrillic < 2
                || latin.is_empty()
                || latin.iter().any(|&ch| cyrillic_homoglyph(ch).is_none())
            {
                return token.to_string();
            }
            token
                .chars()
                .map(|ch| cyrillic_homoglyph(ch).unwrap_or(ch))
                .collect()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Clean OCR table-cell line artifacts: a vertical rule at the cell edge is
/// often read as a trailing `|` (sometimes plus one stray lowercase letter
/// from the neighbouring column) or a leading unmatched `[`/`X|` fragment.
fn clean_ocr_cell_line(text: &str) -> String {
    let mut cleaned = collapse_whitespace(text);
    if cleaned.is_empty() {
        return cleaned;
    }
    if matches!(cleaned.as_str(), "No" | "No.") {
        return "№".to_string();
    }
    if cleaned.starts_with('[') && !cleaned.contains(']') {
        cleaned = cleaned[1..].trim_start().to_string();
    }
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() >= 3 && chars[0].is_alphabetic() && chars[1] == '|' && chars[2].is_whitespace() {
        cleaned = chars[2..]
            .iter()
            .collect::<String>()
            .trim_start()
            .to_string();
    }
    if let Some(pos) = cleaned.rfind('|') {
        let head = cleaned[..pos].trim_end();
        let tail = cleaned[pos + 1..].trim();
        let tail_count = tail.chars().count();
        let head_last_is_letter = head.chars().last().is_some_and(|ch| ch.is_alphabetic());
        let tail_is_single_lower = tail_count == 1
            && tail
                .chars()
                .next()
                .is_some_and(|ch| ch.is_alphabetic() && ch.is_lowercase());
        let strip = if tail_count == 0 {
            !cleaned.trim_start().starts_with('|')
        } else {
            tail_is_single_lower && head_last_is_letter
        };
        if strip {
            cleaned = head.to_string();
        }
    }
    normalize_cyrillic_homoglyphs(&cleaned)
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
    /// `half_window` pixels of `x`.
    fn vertical_rule_coverage(&self, y0: usize, y1: usize, x: f64, half_window: i64) -> f64 {
        if y1 < y0 || y0 >= self.height {
            return 0.0;
        }
        let xc = x.round() as i64;
        let half = half_window.max(RULE_PROBE_TOL);
        let end = y1.min(self.height - 1);
        let mut total = 0usize;
        let mut covered = 0usize;
        for y in y0..=end {
            total += 1;
            for dx in -half..=half {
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
    /// `half_window` pixels of `y`.
    fn horizontal_rule_coverage(&self, x0: usize, x1: usize, y: f64, half_window: i64) -> f64 {
        if x1 < x0 || x0 >= self.width {
            return 0.0;
        }
        let yc = y.round() as i64;
        let half = half_window.max(RULE_PROBE_TOL);
        let end = x1.min(self.width - 1);
        let mut total = 0usize;
        let mut covered = 0usize;
        for x in x0..=end {
            total += 1;
            for dy in -half..=half {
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
    // Slanted scans shift the local rule away from the average grid edge by
    // more than the old fixed ±3px window. Follow the line within the row band,
    // capped so it cannot reach the neighbouring column boundary.
    let band_height = (y1.saturating_sub(y0) + 1) as f64;
    let left_gap = if edge > 0 {
        (grid.col_edges[edge] - grid.col_edges[edge - 1]).max(1.0)
    } else {
        f64::INFINITY
    };
    let right_gap = if edge + 1 < grid.col_edges.len() {
        (grid.col_edges[edge + 1] - grid.col_edges[edge]).max(1.0)
    } else {
        f64::INFINITY
    };
    let neighbor_cap = (left_gap.min(right_gap) * 0.45)
        .floor()
        .max(RULE_PROBE_TOL as f64);
    let adaptive = (band_height * 0.25).round();
    // A tall table can accumulate skew across many short rows; the top/bottom
    // rule is farther from the averaged grid edge than 25% of one row height.
    let table_height = grid.row_edges.last().copied().unwrap_or(0.0).max(0.0)
        - grid.row_edges.first().copied().unwrap_or(0.0).max(0.0);
    let table_skew = (table_height * 0.08).round();
    let half_window = adaptive
        .max(table_skew)
        .min(neighbor_cap)
        .max(RULE_PROBE_TOL as f64) as i64;
    masks.vertical_rule_coverage(y0, y1, grid.col_edges[edge], half_window) >= COVERAGE_MIN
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
    let span_width = (xe.saturating_sub(xs) + 1) as f64;
    let row_gap = (grid.row_edges[edge] - grid.row_edges[edge - 1])
        .min(grid.row_edges[edge + 1] - grid.row_edges[edge])
        .max(1.0);
    let row_cap = (row_gap * 0.45).floor().max(RULE_PROBE_TOL as f64);
    let adaptive = (span_width * 0.01).round().max(RULE_PROBE_TOL as f64);
    let half_window = adaptive.min(row_cap).max(RULE_PROBE_TOL as f64) as i64;
    masks.horizontal_rule_coverage(xs, xe, grid.row_edges[edge], half_window)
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
    /// Median vertical pitch between source OCR text lines (page points).
    line_pitch: f64,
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
    fill: Option<&str>,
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
            let text = clean_ocr_cell_line(&line.text);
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
        line_pitch: 0.0,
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

    let row_centers: Vec<f64> = rows
        .iter()
        .filter(|row| !row.is_empty())
        .map(|row| {
            let sum = row.iter().map(|&index| pieces[index].center_y).sum::<f64>();
            let center = sum / row.len() as f64;
            ctx.map.oy + center * ctx.map.sy
        })
        .collect();
    let mut pitch_values: Vec<f64> = row_centers
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|value| value.is_finite() && *value > 0.5)
        .collect();
    let line_pitch = if pitch_values.is_empty() {
        0.0
    } else {
        pitch_values.sort_by(|a, b| a.total_cmp(b));
        round2(pitch_values[pitch_values.len() / 2])
    };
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
            let mut style = match fill {
                Some(color) if !color.is_empty() => {
                    estimate_line_style_on_fill(image, bbox, &ctx.map, color)
                }
                _ => estimate_line_style(image, bbox, &ctx.map),
            };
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
    // Per-line OCR box heights jitter several points; keep one cell font size
    // (the median) so runs/lines inside a cell stay typographically uniform.
    for run in &mut runs {
        if !run.text.trim().is_empty() && run.font_size > 0.0 {
            run.font_size = font_size;
        }
    }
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
        line_pitch,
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
    line_pitch: f64,
}

/// Snap noisy per-cell OCR font sizes to the table's weighted median when
/// they stay within +/-25% (detector box height varies noticeably between
/// lines, but a printed table body normally uses one type size).
fn snap_ocr_table_font_sizes(entries: &mut [CellEntry]) {
    let mut buckets: Vec<(f64, usize)> = Vec::new();
    let mut total = 0usize;
    for entry in entries.iter() {
        if entry.text.trim().is_empty() || !entry.font_size.is_finite() || entry.font_size <= 0.0 {
            continue;
        }
        let size = round1(entry.font_size);
        let weight = entry.text.chars().count();
        total += weight;
        if let Some(found) = buckets.iter_mut().find(|(known, _)| *known == size) {
            found.1 += weight;
        } else {
            buckets.push((size, weight));
        }
    }
    if total == 0 || buckets.is_empty() {
        return;
    }
    buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cumulative = 0usize;
    let mut median = buckets[0].0;
    for (size, weight) in &buckets {
        cumulative += *weight;
        if cumulative * 2 >= total {
            median = *size;
            break;
        }
    }
    for entry in entries.iter_mut() {
        if entry.text.trim().is_empty() || !entry.font_size.is_finite() {
            continue;
        }
        if (entry.font_size - median).abs() <= 0.25 * median {
            entry.font_size = median;
            for run in &mut entry.runs {
                if !run.text.trim().is_empty() && run.font_size > 0.0 {
                    run.font_size = median;
                }
            }
        }
    }
}

fn header_token_matches(lower_text: &str, token: &str) -> bool {
    if let Some(stem) = token.strip_suffix('*') {
        return lower_text
            .split(|ch: char| !ch.is_alphanumeric())
            .any(|word| !word.is_empty() && word.starts_with(stem));
    }
    if token.chars().all(char::is_alphanumeric) {
        // Plain words match whole words only: "date" must not match "update",
        // "unit" must not match "United", "type" must not match "prototype".
        return lower_text
            .split(|ch: char| !ch.is_alphanumeric())
            .any(|word| word == token);
    }
    lower_text.contains(token)
}

fn header_vocabulary_hits(lower_text: &str) -> usize {
    HEADER_TOKENS
        .iter()
        .filter(|token| header_token_matches(lower_text, token))
        .count()
}

/// One cell of an assembled table grid, in pixel grid coordinates.
struct RawCell {
    row: usize,
    col: usize,
    row_end: usize,
    col_end: usize,
    items: Vec<usize>,
}

struct AssembleInput<'a> {
    col_edges: &'a [f64],
    row_edges: &'a [f64],
    row_fills: &'a [Option<String>],
    border_color: &'a str,
    border_width: f64,
    /// Column alignment inferred from OCR cell geometry for borderless
    /// tables; ruling-line grids derive it from cell gaps instead.
    column_align_hint: Option<&'a [String]>,
    raw_cells: Vec<RawCell>,
}

fn assemble_table(
    image: &RgbImage,
    lines: &[OcrLineInput],
    ctx: &OcrLayoutContext<'_>,
    input: AssembleInput<'_>,
) -> Option<Block> {
    let AssembleInput {
        col_edges,
        row_edges,
        row_fills,
        border_color,
        border_width,
        column_align_hint,
        mut raw_cells,
    } = input;
    let n_rows = row_edges.len().checked_sub(1)?;
    let n_cols = col_edges.len().checked_sub(1)?;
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
    raw_cells.sort_by_key(|cell| (cell.row, cell.col));

    let mut entries: Vec<CellEntry> = Vec::new();
    let mut row_text: Vec<Vec<String>> = vec![vec![String::new(); n_cols]; n_rows];
    let mut column_gaps: BTreeMap<usize, Vec<(usize, f64, f64)>> = BTreeMap::new();
    for cell in raw_cells {
        let (row, col, row_end, col_end) = (cell.row, cell.col, cell.row_end, cell.col_end);
        if row >= n_rows
            || col >= n_cols
            || row_end > n_rows
            || col_end > n_cols
            || row_end <= row
            || col_end <= col
        {
            continue;
        }
        let cell_x0 = col_edges[col];
        let cell_x1 = col_edges[col_end];
        let cell_y0 = row_edges[row];
        let cell_y1 = row_edges[row_end];
        let bbox_px = [cell_x0, cell_y0, cell_x1, cell_y1];
        let width_px = (cell_x1 - cell_x0).max(1.0);
        let colspan = col_end - col;
        let is_full_span = colspan == n_cols;

        let fill = row_fills
            .get(row)
            .and_then(Clone::clone)
            .unwrap_or_default();
        let content = build_cell_content(
            lines,
            &cell.items,
            image,
            ctx,
            (!fill.is_empty()).then_some(fill.as_str()),
        );
        let (mut raw_align, mut pad_left, mut pad_right, left_gap, right_gap) = if content.has_items
        {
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
        if content.has_items {
            if let Some(inferred) = infer_cell_alignment(lines, &cell.items) {
                raw_align = inferred;
                match inferred {
                    "center" => {
                        pad_left = PAD_DEFAULT;
                        pad_right = PAD_DEFAULT;
                    }
                    "right" => {
                        pad_left = PAD_DEFAULT;
                        pad_right = (right_gap * scale_x).min(PAD_MAX);
                    }
                    _ => {
                        pad_left = (left_gap * scale_x).min(PAD_MAX);
                        pad_right = PAD_DEFAULT;
                    }
                }
            }
        }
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
            line_pitch: content.line_pitch,
        });
    }

    snap_ocr_table_font_sizes(&mut entries);

    // Header row detection: a filled first row or header vocabulary marks row
    // 0 as a header (continuation tables may start with data rows, so row 0 is
    // not assumed blindly).
    let mut header_rows: HashSet<usize> = HashSet::new();
    if !row_text.is_empty() {
        let first = row_text[0].join(" ").to_lowercase();
        let hits = header_vocabulary_hits(&first);
        if hits >= 2
            || first.contains('№')
            || first.starts_with("таблица")
            || first.starts_with("table")
            || row_fills.first().is_some_and(Option::is_some)
        {
            header_rows.insert(0);
        }
    }

    // One alignment per body column from the geometry hint (borderless) or
    // median left/right gaps (rule grids); header and full-span rows stay
    // centred like the source tables.
    let mut column_align: BTreeMap<usize, String> = BTreeMap::new();
    if let Some(hint) = column_align_hint {
        for (col, align) in hint.iter().enumerate() {
            if col < n_cols && !align.is_empty() {
                column_align.insert(col, align.clone());
            }
        }
    } else {
        for col in 0..n_cols {
            // Vote from per-cell alignment inferred from line edges first:
            // a wide left-aligned line filling the cell can otherwise look
            // right-aligned by bbox gaps on several rows.
            let mut votes: BTreeMap<&str, usize> = BTreeMap::new();
            let mut total = 0usize;
            for entry in &entries {
                if entry.col != col
                    || entry.col_end != col + 1
                    || entry.row_end != entry.row + 1
                    || header_rows.contains(&entry.row)
                    || entry.text.trim().is_empty()
                {
                    continue;
                }
                *votes.entry(entry.align.as_str()).or_default() += 1;
                total += 1;
            }
            if total >= 2 {
                if let Some((align, _)) = votes
                    .into_iter()
                    .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)))
                {
                    column_align.insert(col, align.to_string());
                }
                continue;
            }
            let Some(gaps) = column_gaps.get(&col) else {
                continue;
            };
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
                column_align.insert(col, "left".to_string());
            } else if right_med <= 0.09 && left_med >= right_med * 1.5 {
                column_align.insert(col, "right".to_string());
            } else if (left_med - right_med).abs() <= 0.12 {
                column_align.insert(col, "center".to_string());
            }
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
            valign: String::new(),
            line_pitch: entry.line_pitch,
            rotation: entry.rotation,
            runs: entry.runs,
        });
    }

    let col_edges_pt: Vec<f64> = col_edges
        .iter()
        .map(|&x| round2(ctx.map.ox + x * ctx.map.sx))
        .collect();
    let row_edges_pt: Vec<f64> = row_edges
        .iter()
        .map(|&y| round2(ctx.map.oy + y * ctx.map.sy))
        .collect();
    let table_bbox = round_bbox(ctx.map.map_bbox([
        col_edges[0],
        row_edges[0],
        col_edges[n_cols],
        row_edges[n_rows],
    ]));
    let table = Table {
        rows: row_text,
        bbox: Some(table_bbox),
        col_edges: col_edges_pt,
        row_edges: row_edges_pt,
        cells,
        border_color: border_color.to_string(),
        border_width,
    };
    let mut block = Block::new(BlockKind::Table, table_bbox);
    block.table = Some(table);
    Some(block)
}

/// Infer cell alignment from multiple visual lines of the cell: left-aligned
/// lines share x0, right-aligned share x1, centered share the center. The
/// overall bbox-gap heuristic can't distinguish a wide left-aligned line
/// nearly filling the cell from a right-aligned one.
fn infer_cell_alignment(lines: &[OcrLineInput], items: &[usize]) -> Option<&'static str> {
    let mut starts: Vec<f64> = Vec::new();
    let mut ends: Vec<f64> = Vec::new();
    let mut centers: Vec<f64> = Vec::new();
    for &index in items {
        let Some(line) = lines.get(index) else {
            continue;
        };
        let bb = line.bbox;
        if !bb.iter().all(|value| value.is_finite()) || bb[2] <= bb[0] {
            continue;
        }
        starts.push(bb[0]);
        ends.push(bb[2]);
        centers.push((bb[0] + bb[2]) / 2.0);
    }
    if starts.len() < 2 {
        return None;
    }
    let spread = |values: &[f64]| {
        values.iter().fold(f64::NEG_INFINITY, |a, v| a.max(*v))
            - values.iter().fold(f64::INFINITY, |a, v| a.min(*v))
    };
    let left_spread = spread(&starts);
    let right_spread = spread(&ends);
    let center_spread = spread(&centers);
    let tol = 4.0;
    if left_spread <= tol && right_spread > left_spread + 2.0 {
        return Some("left");
    }
    if right_spread <= tol && left_spread > right_spread + 2.0 {
        return Some("right");
    }
    if center_spread <= tol
        && left_spread > center_spread + 2.0
        && right_spread > center_spread + 2.0
    {
        return Some("center");
    }
    if left_spread + 2.0 < right_spread && left_spread + 2.0 < center_spread {
        return Some("left");
    }
    if right_spread + 2.0 < left_spread && right_spread + 2.0 < center_spread {
        return Some("right");
    }
    if center_spread + 2.0 < left_spread && center_spread + 2.0 < right_spread {
        return Some("center");
    }
    None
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

    let mut raw_cells: Vec<RawCell> = Vec::new();
    let mut covered = vec![vec![false; n_cols]; n_rows];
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
            let mut items: Vec<usize> = Vec::new();
            for row_slots in slots.iter().take(row_end).skip(row) {
                for cell_slots in row_slots.iter().take(col_end).skip(col) {
                    items.extend(cell_slots.iter().copied());
                }
            }
            raw_cells.push(RawCell {
                row,
                col,
                row_end,
                col_end,
                items,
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

    let border_width = if grid.border_thickness > 0.0 && ctx.map.sx.is_finite() && ctx.map.sx > 0.0
    {
        round2((grid.border_thickness * ctx.map.sx).clamp(0.5, 1.0))
    } else {
        DEFAULT_BORDER_WIDTH
    };
    assemble_table(
        image,
        lines,
        ctx,
        AssembleInput {
            col_edges: &grid.col_edges,
            row_edges: &grid.row_edges,
            row_fills: &grid.row_fills,
            border_color: &grid.border_color,
            border_width,
            column_align_hint: None,
            raw_cells,
        },
    )
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn short_cell_text(text: &str) -> bool {
    let words = word_count(text);
    (1..=BORDERLESS_MAX_CELL_WORDS).contains(&words)
        && text.chars().count() <= BORDERLESS_MAX_CELL_CHARS
}

/// Numeric/date/currency cell content (digits plus separators, signs,
/// percent and currency marks). Plain text cells are not numeric.
fn numeric_like(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut has_digit = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            has_digit = true;
            continue;
        }
        if matches!(
            ch,
            ' ' | '\u{a0}'
                | ','
                | '.'
                | '+'
                | '-'
                | '%'
                | '$'
                | '€'
                | '£'
                | '¥'
                | '₽'
                | '#'
                | '/'
                | ':'
                | 'x'
                | 'X'
        ) {
            continue;
        }
        return false;
    }
    has_digit
}

/// Strong numeric evidence for borderless evidence: decimal/grouping
/// separators between digits, currency/percent marks or a unit suffix.
/// Plain integers (TOC page numbers, years, checklists) do not qualify.
fn strong_numeric_like(text: &str) -> bool {
    if !numeric_like(text) {
        return false;
    }
    let trimmed = text.trim();
    if trimmed
        .chars()
        .any(|ch| matches!(ch, '%' | '$' | '€' | '£' | '¥' | '₽'))
    {
        return true;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    for triple in chars.windows(3) {
        if matches!(triple[1], '.' | ',' | ' ' | '\u{a0}')
            && triple[0].is_ascii_digit()
            && triple[2].is_ascii_digit()
        {
            return true;
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.ends_with('x') && lower.chars().any(|ch| ch.is_ascii_digit())
}

fn cell_text(lines: &[OcrLineInput], indices: &[usize]) -> String {
    let joined = indices
        .iter()
        .filter_map(|&index| lines.get(index))
        .map(|line| clean_ocr_cell_line(&line.text))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    normalize_ocr_line_text(&joined)
}

#[derive(Debug, Clone)]
struct BorderlessCell {
    lines: Vec<usize>,
    x0: f64,
    x1: f64,
    top: f64,
    bottom: f64,
}

#[derive(Debug, Clone)]
struct OcrVisualRow {
    cells: Vec<BorderlessCell>,
    top: f64,
    bottom: f64,
}

#[derive(Debug, Clone, Default)]
struct ColumnTrack {
    intervals: Vec<(f64, f64)>,
}

#[derive(Debug, Clone)]
struct RunCell {
    col_start: usize,
    col_end: usize,
    x0: f64,
    x1: f64,
    top: f64,
    bottom: f64,
    lines: Vec<usize>,
}

#[derive(Debug, Clone)]
struct RunRow {
    cells: Vec<RunCell>,
    top: f64,
    bottom: f64,
    /// Indices of the source `OcrVisualRow`s (candidate rows) merged into
    /// this table row; used to bound continuation attachment to the run.
    source_rows: Vec<usize>,
}

struct BorderlessRun {
    rows: Vec<RunRow>,
    tracks: Vec<ColumnTrack>,
}

fn same_visual_row(a_top: f64, a_bottom: f64, b_top: f64, b_bottom: f64) -> bool {
    let min_h = (a_bottom - a_top).min(b_bottom - b_top);
    if !min_h.is_finite() || min_h <= 0.0 {
        return false;
    }
    let overlap = a_bottom.min(b_bottom) - a_top.max(b_top);
    overlap >= 0.5 * min_h
}

/// Cluster OCR lines by y-centre into visual rows and split each row into
/// cells at horizontal gaps wider than [`BORDERLESS_CELL_GAP_FACTOR`] times
/// the median line height.
fn borderless_visual_rows(lines: &[OcrLineInput], consumed: &[bool]) -> (Vec<OcrVisualRow>, f64) {
    let mut heights: Vec<f64> = Vec::new();
    let mut indices: Vec<usize> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if consumed.get(index).copied().unwrap_or(false) {
            continue;
        }
        if collapse_whitespace(&line.text).is_empty() {
            continue;
        }
        let bbox = line.bbox;
        if !bbox.iter().all(|value| value.is_finite()) || bbox[2] <= bbox[0] || bbox[3] <= bbox[1] {
            continue;
        }
        if line_rotation(line) != 0.0 {
            continue;
        }
        heights.push(bbox[3] - bbox[1]);
        indices.push(index);
    }
    let median_h = median_f64(heights).max(1.0);
    indices.sort_by(|&a, &b| {
        let center_a = (lines[a].bbox[1] + lines[a].bbox[3]) / 2.0;
        let center_b = (lines[b].bbox[1] + lines[b].bbox[3]) / 2.0;
        center_a
            .total_cmp(&center_b)
            .then_with(|| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]))
    });
    let mut groups: Vec<(Vec<usize>, f64, f64)> = Vec::new();
    for index in indices {
        let bbox = lines[index].bbox;
        if let Some((members, top, bottom)) = groups.last_mut() {
            if same_visual_row(*top, *bottom, bbox[1], bbox[3]) {
                members.push(index);
                *top = top.min(bbox[1]);
                *bottom = bottom.max(bbox[3]);
                continue;
            }
        }
        groups.push((vec![index], bbox[1], bbox[3]));
    }
    let mut rows: Vec<OcrVisualRow> = Vec::with_capacity(groups.len());
    for (mut members, top, bottom) in groups {
        members.sort_by(|&a, &b| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]));
        let mut cells: Vec<BorderlessCell> = Vec::new();
        for index in members {
            let bbox = lines[index].bbox;
            if let Some(current) = cells.last_mut() {
                let gap = bbox[0] - current.x1;
                if gap <= BORDERLESS_CELL_GAP_FACTOR * median_h {
                    current.lines.push(index);
                    current.x0 = current.x0.min(bbox[0]);
                    current.x1 = current.x1.max(bbox[2]);
                    current.top = current.top.min(bbox[1]);
                    current.bottom = current.bottom.max(bbox[3]);
                    continue;
                }
            }
            cells.push(BorderlessCell {
                lines: vec![index],
                x0: bbox[0],
                x1: bbox[2],
                top: bbox[1],
                bottom: bbox[3],
            });
        }
        rows.push(OcrVisualRow { cells, top, bottom });
    }
    (rows, median_h)
}

fn is_candidate_row(row: &OcrVisualRow, lines: &[OcrLineInput]) -> bool {
    row.cells.len() >= 2
        && row
            .cells
            .iter()
            .all(|cell| short_cell_text(&cell_text(lines, &cell.lines)))
}

fn interval_match_ratio(a: (f64, f64), b: (f64, f64)) -> f64 {
    let overlap = (a.1.min(b.1) - a.0.max(b.0)).max(0.0);
    let min_width = (a.1 - a.0).min(b.1 - b.0);
    if min_width <= 1e-6 {
        0.0
    } else {
        overlap / min_width
    }
}

fn matching_tracks(cell: &BorderlessCell, tracks: &[ColumnTrack]) -> Vec<usize> {
    tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| {
            let best = track
                .intervals
                .iter()
                .map(|&interval| interval_match_ratio((cell.x0, cell.x1), interval))
                .fold(0.0_f64, f64::max);
            (best >= BORDERLESS_MATCH_RATIO).then_some(index)
        })
        .collect()
}

fn start_run(row: &OcrVisualRow, row_index: usize) -> BorderlessRun {
    let mut cells = Vec::with_capacity(row.cells.len());
    let mut tracks = Vec::with_capacity(row.cells.len());
    for (col, cell) in row.cells.iter().enumerate() {
        cells.push(RunCell {
            col_start: col,
            col_end: col + 1,
            x0: cell.x0,
            x1: cell.x1,
            top: cell.top,
            bottom: cell.bottom,
            lines: cell.lines.clone(),
        });
        tracks.push(ColumnTrack {
            intervals: vec![(cell.x0, cell.x1)],
        });
    }
    BorderlessRun {
        rows: vec![RunRow {
            cells,
            top: row.top,
            bottom: row.bottom,
            source_rows: vec![row_index],
        }],
        tracks,
    }
}

/// Match `row` cells to the run's existing columns by horizontal overlap.
/// Returns `None` when any cell matches no column, matches a non-contiguous
/// span, or two cells claim the same column.
fn match_by_overlap(
    run: &BorderlessRun,
    row: &OcrVisualRow,
) -> Option<Vec<(usize, usize, BorderlessCell)>> {
    let mut assignments: Vec<(usize, usize, BorderlessCell)> = Vec::new();
    let mut used = vec![false; run.tracks.len()];
    for cell in &row.cells {
        let matches = matching_tracks(cell, &run.tracks);
        let first = *matches.first()?;
        let last = *matches.last()?;
        if last + 1 - first != matches.len() || (first..=last).any(|col| used[col]) {
            return None;
        }
        for slot in used.iter_mut().take(last + 1).skip(first) {
            *slot = true;
        }
        assignments.push((first, last + 1, cell.clone()));
    }
    Some(assignments)
}

/// Try to append `row` to the column model of `run`. Cells first match
/// columns by horizontal overlap (allowing a cell to cover a contiguous
/// column range, i.e. colspan). When the row has one cell per column, an
/// ordered left-to-right mapping is accepted as a fallback: centred headers
/// can be wider or shifted relative to right-aligned body cells while still
/// occupying the same columns, and later alignment validation checks the body.
fn extend_run(run: &mut BorderlessRun, row: &OcrVisualRow, row_index: usize) -> bool {
    let assignments = match match_by_overlap(run, row) {
        Some(assignments) => assignments,
        None if row.cells.len() == run.tracks.len() => row
            .cells
            .iter()
            .enumerate()
            .map(|(col, cell)| (col, col + 1, cell.clone()))
            .collect(),
        None => return false,
    };
    for (start, end, cell) in &assignments {
        if end - start == 1 {
            run.tracks[*start].intervals.push((cell.x0, cell.x1));
        }
    }
    let cells = assignments
        .into_iter()
        .map(|(start, end, cell)| RunCell {
            col_start: start,
            col_end: end,
            x0: cell.x0,
            x1: cell.x1,
            top: cell.top,
            bottom: cell.bottom,
            lines: cell.lines,
        })
        .collect();
    run.rows.push(RunRow {
        cells,
        top: row.top,
        bottom: row.bottom,
        source_rows: vec![row_index],
    });
    true
}

fn intervening_rows_are_continuations(
    rows: &[OcrVisualRow],
    lines: &[OcrLineInput],
    start: usize,
    end: usize,
) -> bool {
    rows[start..end]
        .iter()
        .all(|row| row.cells.len() == 1 && short_cell_text(&cell_text(lines, &row.cells[0].lines)))
}

/// Merge adjacent full rows whose boxes almost touch: those are wrapped
/// lines of one multi-line table row (all columns multi-line), not separate
/// table rows. Single wrapped cells next to single-line cells are attached by
/// [`attach_continuations`] instead.
fn merge_wrapped_rows(run: &mut BorderlessRun, median_h: f64) {
    let mut merged: Vec<RunRow> = Vec::new();
    for row in std::mem::take(&mut run.rows) {
        let RunRow {
            cells: next_cells,
            top: next_top,
            bottom: next_bottom,
            source_rows: next_source_rows,
        } = row;
        if let Some(last) = merged.last_mut() {
            let same_shape = last.cells.len() == next_cells.len()
                && last
                    .cells
                    .iter()
                    .zip(next_cells.iter())
                    .all(|(a, b)| a.col_start == b.col_start && a.col_end == b.col_end);
            let gap = next_top - last.bottom;
            if same_shape && gap < BORDERLESS_ROW_MERGE_GAP_FACTOR * median_h {
                for (a, b) in last.cells.iter_mut().zip(next_cells) {
                    a.lines.extend(b.lines);
                    a.x0 = a.x0.min(b.x0);
                    a.x1 = a.x1.max(b.x1);
                    a.top = a.top.min(b.top);
                    a.bottom = a.bottom.max(b.bottom);
                }
                last.top = last.top.min(next_top);
                last.bottom = last.bottom.max(next_bottom);
                last.source_rows.extend(next_source_rows);
                continue;
            }
        }
        merged.push(RunRow {
            cells: next_cells,
            top: next_top,
            bottom: next_bottom,
            source_rows: next_source_rows,
        });
    }
    run.rows = merged;
}

/// Attach single-cell OCR rows **strictly between the run's own table rows**
/// as wrapped continuation lines of the nearest cell in their column.
///
/// A continuation row must be visually adjacent (previous/next row in the
/// page's row list) to a run row or an already attached continuation row, and
/// within the tighter [`BORDERLESS_CONTINUATION_GAP_FACTOR`] gap. Rows outside
/// the run's bounds (for example a short footnote directly below the last
/// table row) are never attached. If any intervening row cannot be attached,
/// the run is rejected so no unconsumed row is left inside the table bbox.
fn attach_continuations(
    run: &mut BorderlessRun,
    all_rows: &[OcrVisualRow],
    lines: &[OcrLineInput],
    consumed: &[bool],
    median_h: f64,
) -> bool {
    let run_indices: HashSet<usize> = run
        .rows
        .iter()
        .flat_map(|row| row.source_rows.iter().copied())
        .collect();
    let Some(&first_run_row) = run_indices.iter().min() else {
        return true;
    };
    let Some(&last_run_row) = run_indices.iter().max() else {
        return true;
    };
    if first_run_row >= last_run_row {
        return true;
    }
    let max_gap = BORDERLESS_CONTINUATION_GAP_FACTOR * median_h;
    let mut attached_rows: HashSet<usize> = run_indices.clone();
    for row_index in (first_run_row + 1)..last_run_row {
        if run_indices.contains(&row_index) {
            continue;
        }
        let Some(row) = all_rows.get(row_index) else {
            return false;
        };
        if row.cells.len() != 1 {
            return false;
        }
        let cell = &row.cells[0];
        if cell
            .lines
            .iter()
            .any(|&index| consumed.get(index).copied().unwrap_or(false))
        {
            return false;
        }
        if !short_cell_text(&cell_text(lines, &cell.lines)) {
            return false;
        }
        let adjacent = (row_index > 0 && attached_rows.contains(&(row_index - 1)))
            || attached_rows.contains(&(row_index + 1));
        if !adjacent {
            return false;
        }
        let matches = matching_tracks(cell, &run.tracks);
        if matches.len() != 1 {
            return false;
        }
        let track = matches[0];
        let mut best: Option<(usize, usize, f64)> = None;
        for (target_row, run_row) in run.rows.iter().enumerate() {
            for (target_cell, run_cell) in run_row.cells.iter().enumerate() {
                if run_cell.col_start != track || run_cell.col_end != track + 1 {
                    continue;
                }
                let gap = (row.top - run_cell.bottom)
                    .max(run_cell.top - row.bottom)
                    .max(0.0);
                if gap > max_gap {
                    continue;
                }
                if best.is_none_or(|(_, _, best_gap)| gap < best_gap) {
                    best = Some((target_row, target_cell, gap));
                }
            }
        }
        let Some((target_row, target_cell, _)) = best else {
            return false;
        };
        let run_row = &mut run.rows[target_row];
        let target = &mut run_row.cells[target_cell];
        target.lines.extend(cell.lines.iter().copied());
        target.x0 = target.x0.min(cell.x0);
        target.x1 = target.x1.max(cell.x1);
        target.top = target.top.min(cell.top);
        target.bottom = target.bottom.max(cell.bottom);
        run_row.top = run_row.top.min(row.top);
        run_row.bottom = run_row.bottom.max(row.bottom);
        attached_rows.insert(row_index);
    }
    true
}

/// Median RGB of the region and a `#RRGGBB` fill when it is visibly darker or
/// more saturated than white paper (for example a dark table header row).
fn background_fill(image: &RgbImage, x0: f64, y0: f64, x1: f64, y1: f64) -> Option<String> {
    if ![x0, y0, x1, y1].iter().all(|value| value.is_finite()) || x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let max_x = f64::from(width - 1);
    let max_y = f64::from(height - 1);
    let ix0 = x0.floor().clamp(0.0, max_x) as u32;
    let iy0 = y0.floor().clamp(0.0, max_y) as u32;
    let ix1 = x1.ceil().clamp(f64::from(ix0 + 1), f64::from(width)) as u32;
    let iy1 = y1.ceil().clamp(f64::from(iy0 + 1), f64::from(height)) as u32;
    if ix1 <= ix0 || iy1 <= iy0 {
        return None;
    }
    let pixels = (ix1 - ix0) as usize * (iy1 - iy0) as usize;
    let stride = ((pixels as f64 / 4096.0).sqrt().ceil() as u32).max(1);
    let mut samples: Vec<[u8; 3]> = Vec::new();
    let mut y = iy0;
    while y < iy1 {
        let mut x = ix0;
        while x < ix1 {
            let pixel = image.get_pixel(x, y);
            samples.push([pixel[0], pixel[1], pixel[2]]);
            x += stride;
        }
        y += stride;
    }
    let rgb = median_rgb(&samples)?;
    let luma = 0.299 * f64::from(rgb[0]) + 0.587 * f64::from(rgb[1]) + 0.114 * f64::from(rgb[2]);
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let min = rgb[0].min(rgb[1]).min(rgb[2]);
    let chroma = f64::from(max - min);
    if luma < BORDERLESS_FILL_MAX_LUMA
        || (chroma > BORDERLESS_FILL_CHROMA && luma < BORDERLESS_FILL_LIGHT_LUMA)
    {
        Some(hex_color(rgb))
    } else {
        None
    }
}

/// Row fill: vote over the backgrounds of its non-empty cells. A continuous
/// dark header band or separately filled dark header cells both yield their
/// `#RRGGBB` fill; white body rows yield `None`.
fn row_background_fill(image: &RgbImage, row: &RunRow, median_h: f64) -> Option<String> {
    let pad = (0.25 * median_h).clamp(2.0, 8.0);
    let mut cell_count = 0usize;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for cell in &row.cells {
        if cell.lines.is_empty() {
            continue;
        }
        cell_count += 1;
        if let Some(color) = background_fill(
            image,
            cell.x0 - pad,
            row.top - pad,
            cell.x1 + pad,
            row.bottom + pad,
        ) {
            *counts.entry(color).or_insert(0) += 1;
        }
    }
    if cell_count == 0 {
        return None;
    }
    let (color, count) = counts.into_iter().max_by_key(|(_, count)| *count)?;
    (count * 2 > cell_count).then_some(color)
}

fn column_alignment(
    members: &[&RunCell],
    header_cell: Option<&RunCell>,
    tolerance: f64,
) -> Option<&'static str> {
    let first = members.first()?;
    let mut left_min = f64::INFINITY;
    let mut left_max = f64::NEG_INFINITY;
    let mut right_min = f64::INFINITY;
    let mut right_max = f64::NEG_INFINITY;
    let mut center_min = f64::INFINITY;
    let mut center_max = f64::NEG_INFINITY;
    for cell in members {
        left_min = left_min.min(cell.x0);
        left_max = left_max.max(cell.x0);
        right_min = right_min.min(cell.x1);
        right_max = right_max.max(cell.x1);
        let center = (cell.x0 + cell.x1) / 2.0;
        center_min = center_min.min(center);
        center_max = center_max.max(center);
    }
    let left_ok = left_max - left_min <= tolerance;
    let right_ok = right_max - right_min <= tolerance;
    let center_ok = center_max - center_min <= tolerance;
    if !(left_ok || right_ok || center_ok) {
        return None;
    }
    if members.len() == 1 {
        if let Some(header) = header_cell {
            let left_distance = (first.x0 - header.x0).abs();
            let right_distance = (first.x1 - header.x1).abs();
            if right_distance + tolerance < left_distance {
                return Some("right");
            }
            if left_distance + tolerance < right_distance {
                return Some("left");
            }
        }
        return Some("left");
    }
    if left_ok {
        Some("left")
    } else if right_ok {
        Some("right")
    } else {
        Some("center")
    }
}

fn edges_are_increasing(edges: &[f64]) -> bool {
    edges.len() >= 2
        && edges
            .windows(2)
            .all(|pair| pair[0].is_finite() && pair[1].is_finite() && pair[1] > pair[0] + 0.25)
}

fn bboxes_overlap(a: BBox, b: BBox) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

struct BorderlessContext<'a, 'b> {
    image: &'a RgbImage,
    lines: &'a [OcrLineInput],
    ctx: &'a OcrLayoutContext<'b>,
    all_rows: &'a [OcrVisualRow],
    consumed: &'a [bool],
    median_h: f64,
    rule_boxes: &'a [BBox],
}

fn finalize_borderless_run(
    context: &BorderlessContext<'_, '_>,
    mut run: BorderlessRun,
) -> Option<(Block, Vec<usize>)> {
    let BorderlessContext {
        image,
        lines,
        ctx,
        all_rows,
        consumed,
        median_h,
        rule_boxes,
    } = *context;
    merge_wrapped_rows(&mut run, median_h);
    if run.rows.len() < 2 {
        return None;
    }
    let n_cols = run.tracks.len();
    if n_cols < 2 {
        return None;
    }
    if !attach_continuations(&mut run, all_rows, lines, consumed, median_h) {
        return None;
    }
    let n_rows = run.rows.len();
    if n_rows < 2 {
        return None;
    }

    // Grid shape: every cell maps to valid non-overlapping column ranges and
    // each row still has at least two cells.
    let mut cover_count = vec![0usize; n_cols];
    let mut single_members: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n_cols];
    for (row_index, row) in run.rows.iter().enumerate() {
        if row.cells.len() < 2 {
            return None;
        }
        let mut sorted: Vec<usize> = (0..row.cells.len()).collect();
        sorted.sort_by_key(|&cell_index| row.cells[cell_index].col_start);
        let mut previous_end = 0usize;
        for cell_index in sorted {
            let cell = &row.cells[cell_index];
            if cell.col_start >= cell.col_end
                || cell.col_end > n_cols
                || cell.col_start < previous_end
            {
                return None;
            }
            for slot in cover_count
                .iter_mut()
                .take(cell.col_end)
                .skip(cell.col_start)
            {
                *slot += 1;
            }
            previous_end = cell.col_end;
            if cell.col_end - cell.col_start == 1 {
                single_members[cell.col_start].push((row_index, cell_index));
            }
        }
    }
    let min_coverage = ((n_rows as f64 * 0.6).ceil() as usize).max(2).min(n_rows);
    if cover_count.iter().any(|&count| count < min_coverage)
        || single_members.iter().any(Vec::is_empty)
    {
        return None;
    }

    // Row backgrounds become fills; the first row's fill also marks a header.
    let row_fills: Vec<Option<String>> = run
        .rows
        .iter()
        .map(|row| row_background_fill(image, row, median_h))
        .collect();
    let first_text = run.rows[0]
        .cells
        .iter()
        .map(|cell| cell_text(lines, &cell.lines))
        .collect::<Vec<_>>()
        .join(" ");
    let first_lower = first_text.to_lowercase();
    let header_hits = header_vocabulary_hits(&first_lower);
    let dark_header = row_fills[0].is_some();
    let header = dark_header
        || header_hits >= 2
        || first_lower.contains('№')
        || first_lower.starts_with("таблица")
        || first_lower.starts_with("table");

    // Column alignment from body-row cell edges (exclude a centred header).
    let align_tolerance =
        (BORDERLESS_ALIGN_FACTOR * median_h).clamp(BORDERLESS_ALIGN_MIN, BORDERLESS_ALIGN_MAX);
    let mut column_align: Vec<String> = vec![String::new(); n_cols];
    for (col, slot) in column_align.iter_mut().enumerate() {
        let all_members: Vec<&RunCell> = single_members[col]
            .iter()
            .map(|&(row_index, cell_index)| &run.rows[row_index].cells[cell_index])
            .collect();
        let body_members: Vec<&RunCell> = single_members[col]
            .iter()
            .filter(|&&(row_index, _)| !(header && row_index == 0))
            .map(|&(row_index, cell_index)| &run.rows[row_index].cells[cell_index])
            .collect();
        let members = if body_members.is_empty() {
            all_members
        } else {
            body_members
        };
        let header_cell = if header {
            run.rows[0].cells.iter().find(|cell| {
                cell.col_start <= col && cell.col_end > col && cell.col_end - cell.col_start == 1
            })
        } else {
            None
        };
        let kind = column_alignment(&members, header_cell, align_tolerance)?;
        *slot = kind.to_string();
    }

    // Column extents must be separated by real gutters, in column order.
    let mut hulls: Vec<(f64, f64)> = vec![(f64::INFINITY, f64::NEG_INFINITY); n_cols];
    for row in &run.rows {
        for cell in &row.cells {
            if cell.col_end - cell.col_start == 1 {
                let col = cell.col_start;
                hulls[col].0 = hulls[col].0.min(cell.x0);
                hulls[col].1 = hulls[col].1.max(cell.x1);
            }
        }
    }
    if hulls
        .iter()
        .any(|&(left, right)| !left.is_finite() || !right.is_finite() || right <= left)
    {
        return None;
    }
    let column_gap_min = BORDERLESS_COLUMN_GAP_FACTOR * median_h;
    for col in 0..n_cols - 1 {
        if hulls[col + 1].0 - hulls[col].1 < column_gap_min {
            return None;
        }
    }

    // Short text average and strong evidence: at least two RU/EN header words
    // (whole-word/explicit-stem matches), a dark filled header, or at least
    // two strong numeric columns over three-plus rows. This rejects two-column
    // prose, TOC title+page-number rows, year/event lists and plain-word
    // alignments; a single plain-integer number column is not enough.
    let mut total_words = 0usize;
    let mut line_count = 0usize;
    for row in &run.rows {
        for cell in &row.cells {
            for &index in &cell.lines {
                let text = lines
                    .get(index)
                    .map(|line| collapse_whitespace(&line.text))
                    .unwrap_or_default();
                total_words += word_count(&text);
                line_count += 1;
            }
        }
    }
    if line_count == 0 {
        return None;
    }
    let avg_words = total_words as f64 / line_count as f64;
    if avg_words > BORDERLESS_MAX_AVG_WORDS {
        return None;
    }
    let mut strong_numeric_columns = 0usize;
    for col in 0..n_cols {
        let mut count = 0usize;
        let mut strong = 0usize;
        for row in &run.rows {
            for cell in &row.cells {
                if cell.col_start == col && cell.col_end == col + 1 {
                    let text = cell_text(lines, &cell.lines);
                    if !text.trim().is_empty() {
                        count += 1;
                        if strong_numeric_like(&text) {
                            strong += 1;
                        }
                    }
                }
            }
        }
        if count >= 2 && strong * 5 >= count * 3 {
            strong_numeric_columns += 1;
        }
    }
    let header_evidence = dark_header || header_hits >= 2;
    let numeric_evidence = strong_numeric_columns >= 2 && n_rows >= 3;
    if !(header_evidence || numeric_evidence) {
        return None;
    }

    // Pixel grid edges: columns hug their cell content extents; rows split
    // midway between adjacent row boxes.
    let pad_x = (0.15 * median_h).clamp(2.0, 6.0);
    let mut col_edges: Vec<f64> = Vec::with_capacity(n_cols + 1);
    col_edges.push(hulls[0].0 - pad_x);
    for col in 0..n_cols.saturating_sub(1) {
        col_edges.push((hulls[col].1 + hulls[col + 1].0) / 2.0);
    }
    col_edges.push(hulls[n_cols - 1].1 + pad_x);
    if !edges_are_increasing(&col_edges) {
        return None;
    }
    let pad_y = (0.12 * median_h).clamp(2.0, 5.0);
    let mut row_edges: Vec<f64> = Vec::with_capacity(n_rows + 1);
    row_edges.push(run.rows[0].top - pad_y);
    for row in 1..n_rows {
        row_edges.push((run.rows[row - 1].bottom + run.rows[row].top) / 2.0);
    }
    row_edges.push(run.rows[n_rows - 1].bottom + pad_y);
    if !edges_are_increasing(&row_edges) {
        return None;
    }
    let table_bbox = [
        col_edges[0],
        row_edges[0],
        col_edges[n_cols],
        row_edges[n_rows],
    ];
    if rule_boxes
        .iter()
        .any(|&rule_box| bboxes_overlap(table_bbox, rule_box))
    {
        return None;
    }

    let mut raw_cells: Vec<RawCell> = Vec::new();
    let mut used_lines: Vec<usize> = Vec::new();
    for (row_index, row) in run.rows.iter().enumerate() {
        let mut cells: Vec<&RunCell> = row.cells.iter().collect();
        cells.sort_by_key(|cell| cell.col_start);
        let mut covered = vec![false; n_cols];
        for cell in cells {
            raw_cells.push(RawCell {
                row: row_index,
                col: cell.col_start,
                row_end: row_index + 1,
                col_end: cell.col_end,
                items: cell.lines.clone(),
            });
            for slot in covered.iter_mut().take(cell.col_end).skip(cell.col_start) {
                *slot = true;
            }
            used_lines.extend(cell.lines.iter().copied());
        }
        for (col, is_covered) in covered.iter().enumerate() {
            if !is_covered {
                raw_cells.push(RawCell {
                    row: row_index,
                    col,
                    row_end: row_index + 1,
                    col_end: col + 1,
                    items: Vec::new(),
                });
            }
        }
    }
    used_lines.sort_unstable();
    used_lines.dedup();
    let block = assemble_table(
        image,
        lines,
        ctx,
        AssembleInput {
            col_edges: &col_edges,
            row_edges: &row_edges,
            row_fills: &row_fills,
            border_color: "",
            border_width: 0.0,
            column_align_hint: Some(&column_align),
            raw_cells,
        },
    )?;
    Some((block, used_lines))
}

/// Detect borderless tables from OCR line geometry: cluster visual rows,
/// split cells at wide gaps, find consistent columns with aligned body edges,
/// attach wrapped continuation lines, and validate strong numeric/header/fill
/// evidence. Returns table blocks and consumes only their lines.
fn detect_borderless_tables(
    image: &RgbImage,
    lines: &[OcrLineInput],
    ctx: &OcrLayoutContext<'_>,
    consumed: &mut [bool],
    rule_boxes: &[BBox],
) -> Vec<Block> {
    let (rows, median_h) = borderless_visual_rows(lines, consumed);
    if rows.is_empty() {
        return Vec::new();
    }
    let candidates: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| is_candidate_row(row, lines))
        .map(|(index, _)| index)
        .collect();
    if candidates.len() < 2 {
        return Vec::new();
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut start = 0usize;
    while start < candidates.len() {
        let first = candidates[start];
        let mut run = start_run(&rows[first], first);
        let mut end = start;
        while end + 1 < candidates.len() {
            let previous = candidates[end];
            let next = candidates[end + 1];
            if !intervening_rows_are_continuations(&rows, lines, previous + 1, next) {
                break;
            }
            if rows[next].top - rows[previous].bottom > BORDERLESS_MAX_ROW_GAP_FACTOR * median_h {
                break;
            }
            if !extend_run(&mut run, &rows[next], next) {
                break;
            }
            end += 1;
        }
        if run.rows.len() >= 2 {
            let context = BorderlessContext {
                image,
                lines,
                ctx,
                all_rows: &rows,
                consumed,
                median_h,
                rule_boxes,
            };
            if let Some((block, used)) = finalize_borderless_run(&context, run) {
                for index in &used {
                    if let Some(slot) = consumed.get_mut(*index) {
                        *slot = true;
                    }
                }
                blocks.push(block);
                start = end + 1;
                continue;
            }
        }
        start += 1;
    }
    blocks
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
    let analysis = analyze(image);
    let mut consumed = vec![false; lines.len()];
    let mut blocks: Vec<Block> = Vec::new();
    let mut rule_boxes: Vec<BBox> = Vec::new();
    if let Some(analysis) = analysis {
        for grid in &analysis.grids {
            rule_boxes.push(grid.bbox);
            if let Some(block) =
                build_table(image, &analysis.masks, grid, lines, ctx, &mut consumed)
            {
                blocks.push(block);
            }
        }
    }
    blocks.extend(detect_borderless_tables(
        image,
        lines,
        ctx,
        &mut consumed,
        &rule_boxes,
    ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_alignment_inferred_from_line_edges() {
        let input = |text: &str, bbox: BBox| OcrLineInput {
            text: text.to_string(),
            bbox,
            quad: [
                [bbox[0], bbox[1]],
                [bbox[2], bbox[1]],
                [bbox[2], bbox[3]],
                [bbox[0], bbox[3]],
            ],
            angle: 0.0,
            confidence: 0.9,
        };
        let left = vec![
            input("Разработка", [120.0, 100.0, 280.0, 114.0]),
            input("Плана", [120.0, 115.0, 180.0, 129.0]),
            input("коррупции", [120.0, 130.0, 250.0, 144.0]),
        ];
        assert_eq!(infer_cell_alignment(&left, &[0, 1, 2]), Some("left"));
        let center = vec![
            input("Мероприятия", [180.0, 100.0, 300.0, 114.0]),
            input("Сроки", [200.0, 115.0, 280.0, 129.0]),
        ];
        assert_eq!(infer_cell_alignment(&center, &[0, 1]), Some("center"));
        let right = vec![
            input("Директор", [200.0, 100.0, 300.0, 114.0]),
            input("по кадрам", [210.0, 115.0, 300.0, 129.0]),
        ];
        assert_eq!(infer_cell_alignment(&right, &[0, 1]), Some("right"));
        assert_eq!(infer_cell_alignment(&left[..1], &[0]), None);
    }

    #[test]
    fn cell_line_strips_border_artifacts_and_fixes_homoglyphs() {
        // Trailing rule + stray letter from the neighbouring column.
        assert_eq!(
            clean_ocr_cell_line("Организация личного приема|п"),
            "Организация личного приема"
        );
        assert_eq!(
            clean_ocr_cell_line("Размещение на сайте школы|я"),
            "Размещение на сайте школы"
        );
        assert_eq!(
            clean_ocr_cell_line("деятельности по реализации|"),
            "деятельности по реализации"
        );
        // Leading unmatched bracket, leading stray `а| ` and trailing pipe.
        assert_eq!(clean_ocr_cell_line("[специалист по"), "специалист по");
        assert_eq!(
            clean_ocr_cell_line("а| по графику в течение года |"),
            "по графику в течение года"
        );
        // Latin homoglyphs inside Cyrillic words.
        assert_eq!(clean_ocr_cell_line("Дiректор"), "Директор");
        assert_eq!(clean_ocr_cell_line("Diректor"), "Директор");
        assert_eq!(
            clean_ocr_cell_line("реализация в МАOУ СОШ № 1"),
            "реализация в МАОУ СОШ № 1"
        );
        // Legitimate bracketed citations and mixed Latin+digit tokens survive.
        assert_eq!(clean_ocr_cell_line("[1]"), "[1]");
        assert_eq!(clean_ocr_cell_line("PDF-файл"), "PDF-файл");
        assert_eq!(clean_ocr_cell_line("п. 273-Ф3"), "п. 273-Ф3");
        assert_eq!(clean_ocr_cell_line("No"), "№");
    }
}
