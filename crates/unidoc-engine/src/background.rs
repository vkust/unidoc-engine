//! Transparent vector background layer for digital pages.
//!
//! PDFium exposes vector paths as independent line/rect/curve primitives with
//! colours and stroke widths. The DOCX/XLSX/Markdown renderers consume a
//! single background bitmap for form rules, banners and table styling, so the
//! primitives are rasterized into a transparent RGBA PNG at 150 dpi.

use std::io::Cursor;

use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage};
use unidoc_model::{BBox, ImageAsset};
use unidoc_types::{GraphicKind, GraphicPrimitive};

/// Resolution of the rendered background layer.
const BACKGROUND_DPI: f64 = 150.0;
/// Pixel budget for the background canvas: user PDFs can declare huge page
/// boxes (for example 3 m banners); such pages skip the background layer
/// instead of allocating gigabytes. Normal A4/A3 pages are far below both caps.
const MAX_BACKGROUND_SIDE: f64 = 16_384.0;
const MAX_BACKGROUND_PIXELS: f64 = 25_000_000.0;
/// Unstroked fills at or above this value in every channel are paper-white
/// backgrounds and are skipped (they would cover the page with white).
const WHITE_FILL_CHANNEL: u8 = 0xF5;
/// Tolerance in PDF points for a primitive to count as inside a raster image.
const IMAGE_INSIDE_TOLERANCE: f64 = 1.0;
/// Hairline width used when a stroked primitive reports zero width.
const DEFAULT_STROKE_POINTS: f64 = 0.5;

/// Rasterize `primitives` of a page (`page_width` x `page_height` PDF points)
/// into a transparent RGBA PNG at 150 dpi.
///
/// Primitives whose bounding box lies inside any raster image bbox are
/// skipped (the image block already carries those pixels); table lines are
/// kept. Unstroked near-white fills (`#F5F5F5` and lighter) are skipped.
/// Returns `None` when there is nothing to draw or no opaque pixel remains.
pub fn render_background(
    primitives: &[GraphicPrimitive],
    image_bboxes: &[BBox],
    page_width: f64,
    page_height: f64,
) -> Option<ImageAsset> {
    if primitives.is_empty() || !valid_page(page_width, page_height) {
        return None;
    }
    let scale = BACKGROUND_DPI / 72.0;
    let width_px = page_width * scale;
    let height_px = page_height * scale;
    if !width_px.is_finite()
        || !height_px.is_finite()
        || width_px > MAX_BACKGROUND_SIDE
        || height_px > MAX_BACKGROUND_SIDE
        || width_px * height_px > MAX_BACKGROUND_PIXELS
    {
        return None;
    }
    let px_width = (width_px.round() as i64).clamp(1, i64::from(u32::MAX)) as u32;
    let px_height = (height_px.round() as i64).clamp(1, i64::from(u32::MAX)) as u32;
    let mut canvas = RgbaImage::from_pixel(px_width, px_height, Rgba([0, 0, 0, 0]));
    let mut drew = false;

    for primitive in primitives {
        if !primitive.bbox.iter().all(|value| value.is_finite()) {
            continue;
        }
        let Some(bbox) = normalized_bbox(primitive.bbox) else {
            continue;
        };
        if image_bboxes
            .iter()
            .any(|image| bbox_inside_image(&bbox, image))
        {
            continue;
        }
        if is_invisible_white_fill(primitive) {
            continue;
        }
        let stroke = parse_hex_color(&primitive.stroke_color);
        let fill = parse_hex_color(&primitive.fill_color);
        let stroke_px = stroke_width_px(primitive.stroke_width, scale);
        match primitive.kind {
            GraphicKind::Rect => {
                if let Some(color) = fill {
                    draw_filled_rect(&mut canvas, &bbox, scale, color);
                    drew = true;
                }
                if let Some(color) = stroke {
                    draw_stroked_rect(&mut canvas, &bbox, scale, stroke_px, color);
                    drew = true;
                }
            }
            GraphicKind::Line | GraphicKind::Curve => {
                // Only stroke the exact segment geometry. Falling back to the
                // bounding box turns diagonal lines and formula curves into
                // thick blobs, so bbox-only lines are limited to axis-aligned
                // rules (horizontal/vertical) and bbox fills are ignored.
                if let Some(color) = stroke {
                    if primitive.polyline.len() >= 2 {
                        draw_polyline(&mut canvas, &primitive.polyline, scale, stroke_px, color);
                        drew = true;
                    } else if primitive.kind == GraphicKind::Line
                        && (bbox[2] - bbox[0] <= 0.5 || bbox[3] - bbox[1] <= 0.5)
                    {
                        draw_line_primitive(&mut canvas, &bbox, scale, stroke_px, color);
                        drew = true;
                    }
                }
            }
            GraphicKind::Polygon => {
                // Filled non-rectangular shapes (banners, arrowheads, badges)
                // carry their exact closed outline as a polyline.
                if let Some(color) = fill {
                    if primitive.polyline.len() >= 3 {
                        draw_filled_polygon(&mut canvas, &primitive.polyline, scale, color);
                        drew = true;
                    }
                }
                if let Some(color) = stroke {
                    if primitive.polyline.len() >= 2 {
                        draw_polyline(&mut canvas, &primitive.polyline, scale, stroke_px, color);
                        drew = true;
                    }
                }
            }
        }
    }

    if !drew {
        return None;
    }
    // Fast zlib compression keeps the per-document encode time small for the
    // mostly transparent page bitmap; the decoded pixels are unchanged.
    let mut png = Vec::new();
    PngEncoder::new_with_quality(
        &mut Cursor::new(&mut png),
        CompressionType::Fast,
        PngFilterType::Adaptive,
    )
    .write_image(
        canvas.as_raw(),
        px_width,
        px_height,
        ExtendedColorType::Rgba8,
    )
    .ok()?;
    Some(ImageAsset {
        data: png,
        ext: "png".to_string(),
        width: px_width,
        height: px_height,
    })
}

fn valid_page(width: f64, height: f64) -> bool {
    width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0
}

fn normalized_bbox(bbox: BBox) -> Option<BBox> {
    let [x0, y0, x1, y1] = bbox;
    let left = x0.min(x1);
    let top = y0.min(y1);
    let right = x0.max(x1);
    let bottom = y0.max(y1);
    if right <= left && bottom <= top {
        return None;
    }
    Some([left, top, right, bottom])
}

fn bbox_inside_image(primitive: &BBox, image: &BBox) -> bool {
    if !image.iter().all(|value| value.is_finite()) {
        return false;
    }
    let [ix0, iy0, ix1, iy1] = *image;
    let (left, right) = (ix0.min(ix1), ix0.max(ix1));
    let (top, bottom) = (iy0.min(iy1), iy0.max(iy1));
    primitive[0] >= left - IMAGE_INSIDE_TOLERANCE
        && primitive[2] <= right + IMAGE_INSIDE_TOLERANCE
        && primitive[1] >= top - IMAGE_INSIDE_TOLERANCE
        && primitive[3] <= bottom + IMAGE_INSIDE_TOLERANCE
}

fn is_invisible_white_fill(primitive: &GraphicPrimitive) -> bool {
    if !primitive.stroke_color.is_empty() {
        return false;
    }
    match parse_hex_color(&primitive.fill_color) {
        Some([r, g, b, _]) => {
            r >= WHITE_FILL_CHANNEL && g >= WHITE_FILL_CHANNEL && b >= WHITE_FILL_CHANNEL
        }
        None => false,
    }
}

fn parse_hex_color(value: &str) -> Option<[u8; 4]> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |start: usize| u8::from_str_radix(&hex[start..start + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?, 255])
}

fn stroke_width_px(width: f64, scale: f64) -> f64 {
    let points = if width.is_finite() && width > 0.0 {
        width
    } else {
        DEFAULT_STROKE_POINTS
    };
    (points * scale).max(1.0)
}

fn draw_filled_rect(canvas: &mut RgbaImage, bbox: &BBox, scale: f64, color: [u8; 4]) {
    let x0 = (bbox[0] * scale).round() as i64;
    let y0 = (bbox[1] * scale).round() as i64;
    let mut x1 = (bbox[2] * scale).round() as i64;
    let mut y1 = (bbox[3] * scale).round() as i64;
    if x1 <= x0 {
        x1 = x0 + 1;
    }
    if y1 <= y0 {
        y1 = y0 + 1;
    }
    let width = i64::from(canvas.width());
    let height = i64::from(canvas.height());
    let row_start = y0.clamp(0, height);
    let row_end = y1.clamp(0, height);
    let col_start = x0.clamp(0, width);
    let col_end = x1.clamp(0, width);
    let pixel = Rgba(color);
    for y in row_start..row_end {
        for x in col_start..col_end {
            canvas.put_pixel(x as u32, y as u32, pixel);
        }
    }
}

fn draw_stroked_rect(
    canvas: &mut RgbaImage,
    bbox: &BBox,
    scale: f64,
    thickness: f64,
    color: [u8; 4],
) {
    let x0 = bbox[0] * scale;
    let y0 = bbox[1] * scale;
    let x1 = bbox[2] * scale;
    let y1 = bbox[3] * scale;
    draw_thick_line(canvas, x0, y0, x1, y0, thickness, color);
    draw_thick_line(canvas, x0, y1, x1, y1, thickness, color);
    draw_thick_line(canvas, x0, y0, x0, y1, thickness, color);
    draw_thick_line(canvas, x1, y0, x1, y1, thickness, color);
}

/// Fill a closed polygon with the even-odd rule using one scanline per pixel
/// row. `points` are PDF points (top-left origin), possibly with the closing
/// vertex repeated.
fn draw_filled_polygon(canvas: &mut RgbaImage, points: &[[f64; 2]], scale: f64, color: [u8; 4]) {
    if points.len() < 3 {
        return;
    }
    let scaled: Vec<[f64; 2]> = points
        .iter()
        .map(|point| [point[0] * scale, point[1] * scale])
        .collect();
    if scaled
        .iter()
        .any(|point| !point[0].is_finite() || !point[1].is_finite())
    {
        return;
    }
    let min_y = scaled
        .iter()
        .map(|point| point[1])
        .fold(f64::INFINITY, f64::min);
    let max_y = scaled
        .iter()
        .map(|point| point[1])
        .fold(f64::NEG_INFINITY, f64::max);
    let height = i64::from(canvas.height());
    let width = i64::from(canvas.width());
    let row_start = min_y.floor().max(0.0) as i64;
    let row_end = (max_y.ceil() as i64 + 1).min(height);
    let pixel = Rgba(color);
    let mut crossings: Vec<f64> = Vec::new();
    for y in row_start..row_end {
        let py = y as f64 + 0.5;
        crossings.clear();
        for index in 0..scaled.len() {
            let a = scaled[index];
            let b = scaled[(index + 1) % scaled.len()];
            let crosses = (a[1] <= py && b[1] > py) || (b[1] <= py && a[1] > py);
            if crosses {
                let t = (py - a[1]) / (b[1] - a[1]);
                crossings.push(a[0] + t * (b[0] - a[0]));
            }
        }
        crossings.sort_by(|a, b| a.total_cmp(b));
        let mut index = 0;
        while index + 1 < crossings.len() {
            // Pixel centers are at x + 0.5; include pixels whose center lies
            // in the half-open span [left, right).
            let col_start = ((crossings[index] - 0.5).ceil() as i64).clamp(0, width);
            let col_end = ((crossings[index + 1] - 0.5).ceil() as i64).clamp(0, width);
            for x in col_start..col_end {
                canvas.put_pixel(x as u32, y as u32, pixel);
            }
            index += 2;
        }
    }
}

fn draw_polyline(
    canvas: &mut RgbaImage,
    points: &[[f64; 2]],
    scale: f64,
    thickness: f64,
    color: [u8; 4],
) {
    for pair in points.windows(2) {
        draw_thick_line(
            canvas,
            pair[0][0] * scale,
            pair[0][1] * scale,
            pair[1][0] * scale,
            pair[1][1] * scale,
            thickness,
            color,
        );
    }
}

fn draw_line_primitive(
    canvas: &mut RgbaImage,
    bbox: &BBox,
    scale: f64,
    thickness: f64,
    color: [u8; 4],
) {
    let x0 = bbox[0] * scale;
    let y0 = bbox[1] * scale;
    let x1 = bbox[2] * scale;
    let y1 = bbox[3] * scale;
    draw_thick_line(canvas, x0, y0, x1, y1, thickness, color);
}

fn draw_thick_line(
    canvas: &mut RgbaImage,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    thickness: f64,
    color: [u8; 4],
) {
    let radius = (thickness / 2.0).max(0.5);
    let min_x = (x0.min(x1) - radius - 1.0).floor() as i64;
    let max_x = (x0.max(x1) + radius + 1.0).ceil() as i64;
    let min_y = (y0.min(y1) - radius - 1.0).floor() as i64;
    let max_y = (y0.max(y1) + radius + 1.0).ceil() as i64;
    let width = i64::from(canvas.width());
    let height = i64::from(canvas.height());
    let row_start = min_y.clamp(0, height);
    let row_end = max_y.clamp(0, height);
    let col_start = min_x.clamp(0, width);
    let col_end = max_x.clamp(0, width);
    let radius_sq = radius * radius;
    let pixel = Rgba(color);
    for y in row_start..row_end {
        let py = y as f64 + 0.5;
        for x in col_start..col_end {
            let px = x as f64 + 0.5;
            if distance_sq_to_segment(px, py, x0, y0, x1, y1) <= radius_sq {
                canvas.put_pixel(x as u32, y as u32, pixel);
            }
        }
    }
}

fn distance_sq_to_segment(px: f64, py: f64, x0: f64, y0: f64, x1: f64, y1: f64) -> f64 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq <= f64::EPSILON {
        0.0
    } else {
        (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0)
    };
    let cx = x0 + t * dx;
    let cy = y0 + t * dy;
    (px - cx) * (px - cx) + (py - cy) * (py - cy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primitive(
        kind: GraphicKind,
        bbox: BBox,
        stroke: &str,
        fill: &str,
        width: f64,
    ) -> GraphicPrimitive {
        GraphicPrimitive {
            kind,
            bbox,
            stroke_color: stroke.to_string(),
            fill_color: fill.to_string(),
            stroke_width: width,
            polyline: Vec::new(),
        }
    }

    #[test]
    fn polyline_line_follows_segment_not_bbox_diagonal() {
        let mut diagonal = primitive(
            GraphicKind::Line,
            [10.0, 10.0, 90.0, 10.0],
            "#000000",
            "",
            2.0,
        );
        // Exact anti-diagonal segment [10,90] -> [90,10] inside bbox below.
        diagonal.bbox = [10.0, 10.0, 90.0, 90.0];
        diagonal.polyline = vec![[10.0, 90.0], [90.0, 10.0]];
        let asset = render_background(&[diagonal], &[], 100.0, 100.0).unwrap();
        let decoded = image::load_from_memory(&asset.data).unwrap().to_rgba8();
        let scale = 150.0 / 72.0;
        let point = |x: f64, y: f64| ((x * scale).round() as u32, (y * scale).round() as u32);
        // A point on the bbox's main diagonal is not on the real anti-diagonal.
        let (x, y) = point(20.0, 20.0);
        assert_eq!(decoded.get_pixel(x, y)[3], 0);
        // A point near the actual anti-diagonal is painted.
        let (x, y) = point(20.0, 80.0);
        assert!(decoded.get_pixel(x, y)[3] > 0);
    }

    #[test]
    fn curve_stroke_is_local_to_polyline() {
        let mut curve = primitive(
            GraphicKind::Curve,
            [10.0, 10.0, 90.0, 90.0],
            "#000000",
            "",
            1.0,
        );
        curve.polyline = vec![[10.0, 10.0], [30.0, 50.0], [50.0, 20.0], [90.0, 90.0]];
        let asset = render_background(&[curve], &[], 100.0, 100.0).unwrap();
        let decoded = image::load_from_memory(&asset.data).unwrap().to_rgba8();
        let scale = 150.0 / 72.0;
        // A corner far from the traced curve stays transparent.
        let (x, y) = ((85.0 * scale) as u32, (15.0 * scale) as u32);
        assert_eq!(decoded.get_pixel(x, y)[3], 0);
        // A stroke pixel is painted near the first polyline segment.
        let (x, y) = ((20.0 * scale) as u32, (30.0 * scale) as u32);
        assert!(decoded.get_pixel(x, y)[3] > 0);
    }

    #[test]
    fn curve_fill_without_geometry_does_not_fill_bbox() {
        let primitives = vec![primitive(
            GraphicKind::Curve,
            [10.0, 10.0, 90.0, 90.0],
            "",
            "#000000",
            0.0,
        )];
        assert!(render_background(&primitives, &[], 100.0, 100.0).is_none());
    }

    #[test]
    fn fill_only_polygon_is_filled_but_bbox_outside_outline_stays_transparent() {
        let mut triangle = primitive(
            GraphicKind::Polygon,
            [10.0, 10.0, 90.0, 90.0],
            "",
            "#CC3300",
            0.0,
        );
        triangle.polyline = vec![[10.0, 90.0], [90.0, 90.0], [10.0, 10.0], [10.0, 90.0]];
        let asset = render_background(&[triangle], &[], 100.0, 100.0).unwrap();
        let decoded = image::load_from_memory(&asset.data).unwrap().to_rgba8();
        let scale = 150.0 / 72.0;
        let sample = |x: f64, y: f64| {
            let px = (x * scale).round() as u32;
            let py = (y * scale).round() as u32;
            decoded.get_pixel(px, py).0
        };
        // Inside the lower-left part of the right triangle.
        assert_eq!(sample(30.0, 80.0), [0xCC, 0x33, 0x00, 255]);
        // The upper-right corner of the bbox is outside the triangle.
        assert_eq!(sample(80.0, 20.0)[3], 0);
    }

    #[test]
    fn empty_or_white_only_primitives_produce_no_background() {
        assert!(render_background(&[], &[], 200.0, 200.0).is_none());
        let white = vec![
            primitive(
                GraphicKind::Rect,
                [0.0, 0.0, 200.0, 20.0],
                "",
                "#FFFFFF",
                0.0,
            ),
            primitive(
                GraphicKind::Rect,
                [0.0, 40.0, 200.0, 60.0],
                "",
                "#F8F8F8",
                0.0,
            ),
        ];
        assert!(render_background(&white, &[], 200.0, 200.0).is_none());
    }

    #[test]
    fn huge_page_skips_background_instead_of_allocating() {
        let primitives = vec![primitive(
            GraphicKind::Line,
            [10.0, 10.0, 100.0, 10.0],
            "#000000",
            "",
            1.0,
        )];
        let start = std::time::Instant::now();
        // 3 m banner page: ~17.7k px side at 150 dpi, >300M RGBA pixels.
        assert!(render_background(&primitives, &[], 8500.0, 8500.0).is_none());
        assert!(render_background(&primitives, &[], 8500.0, 300.0).is_none());
        assert!(render_background(&primitives, &[], 1_000_000.0, 100.0).is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        // Normal A4 still renders normally.
        assert!(render_background(&primitives, &[], 595.28, 841.89).is_some());
    }

    #[test]
    fn line_and_fill_render_into_transparent_rgba_png() {
        let primitives = vec![
            primitive(
                GraphicKind::Line,
                [10.0, 20.0, 90.0, 20.0],
                "#FF0000",
                "",
                1.0,
            ),
            primitive(
                GraphicKind::Rect,
                [10.0, 40.0, 90.0, 60.0],
                "",
                "#0000FF",
                0.0,
            ),
            primitive(
                GraphicKind::Rect,
                [10.0, 70.0, 90.0, 90.0],
                "#00AA00",
                "#FFFF00",
                1.0,
            ),
        ];
        let asset = render_background(&primitives, &[], 100.0, 100.0).unwrap();
        assert_eq!(asset.ext, "png");
        assert_eq!((asset.width, asset.height), (208, 208));
        let decoded = image::load_from_memory(&asset.data).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (208, 208));

        // Canvas stays transparent away from every shape.
        assert_eq!(decoded.get_pixel(0, 0)[3], 0);
        assert_eq!(decoded.get_pixel(200, 5)[3], 0);

        // Red line around y = 20 pt * 150/72 ≈ 41.7 px.
        let red_pixels = decoded
            .pixels()
            .filter(|p| p[3] > 0 && p[0] > 200 && p[1] < 60 && p[2] < 60)
            .count();
        assert!(red_pixels > 50, "red line pixels: {red_pixels}");

        // Blue fill: x 21..187, y 83..125.
        let blue = decoded.get_pixel(100, 100);
        assert_eq!(blue, &Rgba([0, 0, 255, 255]));

        // Yellow fill inside a green border.
        let center = decoded.get_pixel(100, 166);
        assert_eq!(center, &Rgba([255, 255, 0, 255]));
        let border = decoded.get_pixel(21, 166);
        assert_eq!(border, &Rgba([0, 170, 0, 255]));
    }

    #[test]
    fn primitives_inside_raster_image_bboxes_are_skipped() {
        let inside = primitive(
            GraphicKind::Line,
            [20.0, 20.0, 80.0, 20.0],
            "#000000",
            "",
            1.0,
        );
        let outside = primitive(
            GraphicKind::Line,
            [20.0, 80.0, 80.0, 80.0],
            "#000000",
            "",
            1.0,
        );
        let asset = render_background(
            &[inside, outside],
            &[[10.0, 10.0, 90.0, 50.0]],
            100.0,
            100.0,
        )
        .unwrap();
        let decoded = image::load_from_memory(&asset.data).unwrap().to_rgba8();
        // The covered line at y ≈ 41.7 px leaves the area transparent.
        let covered = (35..50).all(|y| decoded.get_pixel(50, y)[3] == 0);
        assert!(covered);
        // The outside line at y ≈ 166.7 px is drawn.
        let drawn = (160..174).any(|y| decoded.get_pixel(50, y)[3] > 0);
        assert!(drawn);
    }

    #[test]
    fn invalid_colors_and_degenerate_bboxes_do_not_panic() {
        let primitives = vec![
            primitive(GraphicKind::Rect, [0.0, 0.0, 0.0, 0.0], "#ZZZZZZ", "", 0.0),
            primitive(
                GraphicKind::Curve,
                [5.0, 5.0, 25.0, 25.0],
                "bad",
                "bad",
                1.0,
            ),
            primitive(
                GraphicKind::Line,
                [f64::NAN, 0.0, 10.0, 10.0],
                "#000000",
                "",
                1.0,
            ),
        ];
        assert!(render_background(&primitives, &[], 50.0, 50.0).is_none());
        assert!(render_background(
            &[primitive(
                GraphicKind::Rect,
                [0.0, 0.0, 10.0, 10.0],
                "",
                "#000000",
                0.0
            )],
            &[],
            0.0,
            50.0
        )
        .is_none());
    }
}
