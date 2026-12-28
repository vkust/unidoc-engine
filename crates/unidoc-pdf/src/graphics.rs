//! Vector graphics extraction from a PDFium page.
//!
//! PDFium reports path segments in the path's local coordinate space (before
//! the page object's transformation matrix) with a bottom-left origin. This
//! module applies the matrix, flips to the top-left origin used by
//! `unidoc-model`, and explodes each path sub-path into per-segment
//! primitives so downstream layout analysis can work with line and rectangle
//! geometry.

use pdfium_render::prelude::{
    PdfColor, PdfMatrix, PdfPage, PdfPageObject, PdfPageObjectCommon, PdfPageObjectsCommon,
    PdfPagePathObject, PdfPathFillMode, PdfPathSegmentType, PdfPathSegments,
};
use unidoc_model::BBox;
use unidoc_types::{GraphicKind, GraphicPrimitive};

use crate::space::PageSpace;
use crate::PdfError;

const EPSILON: f64 = 0.01;

struct Style {
    stroke_color: String,
    fill_color: String,
    stroke_width: f64,
}

enum SubSegment {
    Line {
        from: [f64; 2],
        to: [f64; 2],
    },
    Curve {
        from: [f64; 2],
        points: Vec<[f64; 2]>,
    },
}

struct SubPath {
    start: [f64; 2],
    cursor: [f64; 2],
    segments: Vec<SubSegment>,
    pending_curve: Vec<[f64; 2]>,
    closed: bool,
}

impl SubPath {
    fn new(start: [f64; 2]) -> Self {
        Self {
            start,
            cursor: start,
            segments: Vec::new(),
            pending_curve: Vec::new(),
            closed: false,
        }
    }

    fn flush_curve(&mut self) {
        if self.pending_curve.is_empty() {
            return;
        }

        let points = std::mem::take(&mut self.pending_curve);
        if let Some(&to) = points.last() {
            if points.len() > 1 || !same_point(self.cursor, to) {
                self.segments.push(SubSegment::Curve {
                    from: self.cursor,
                    points,
                });
            }
            self.cursor = to;
        }
    }

    fn finish(mut self) -> Self {
        self.flush_curve();
        if self.closed && !same_point(self.cursor, self.start) {
            let from = self.cursor;
            self.cursor = self.start;
            self.segments.push(SubSegment::Line {
                from,
                to: self.start,
            });
        }
        if same_point(self.cursor, self.start) {
            self.closed = true;
        }
        self
    }
}

pub(crate) fn extract_graphics(
    page: &PdfPage<'_>,
    space: PageSpace,
) -> Result<Vec<GraphicPrimitive>, PdfError> {
    let mut primitives = Vec::new();
    let objects: Vec<PdfPageObject<'_>> = page.objects().iter().collect();
    collect_object_graphics(&objects, None, space, &mut primitives, 0)?;
    Ok(primitives)
}

/// Recursively extract path primitives from page objects and form XObjects.
/// Figures (charts, diagrams) in many PDFs are form XObjects whose child paths
/// are not listed among the page's top-level objects.
fn collect_object_graphics(
    objects: &[PdfPageObject<'_>],
    parent_matrix: Option<PdfMatrix>,
    space: PageSpace,
    primitives: &mut Vec<GraphicPrimitive>,
    depth: usize,
) -> Result<(), PdfError> {
    if depth > 8 {
        return Ok(());
    }
    for object in objects {
        if let Some(path) = object.as_path_object() {
            extract_path_graphics(path, parent_matrix, space, primitives)?;
        } else if let Some(form) = object.as_x_object_form_object() {
            let form_matrix = form
                .matrix()
                .map_err(|err| PdfError::Decode(format!("cannot read form matrix: {err}")))?;
            let combined = match parent_matrix {
                Some(parent) => form_matrix.multiply(parent),
                None => form_matrix,
            };
            let children: Vec<PdfPageObject<'_>> = form.iter().collect();
            collect_object_graphics(&children, Some(combined), space, primitives, depth + 1)?;
        }
    }
    Ok(())
}

fn extract_path_graphics(
    path: &PdfPagePathObject<'_>,
    parent_matrix: Option<PdfMatrix>,
    space: PageSpace,
    primitives: &mut Vec<GraphicPrimitive>,
) -> Result<(), PdfError> {
    let fill_mode = path.fill_mode().unwrap_or(PdfPathFillMode::None);
    let stroked = path.is_stroked().unwrap_or(false);
    if fill_mode == PdfPathFillMode::None && !stroked {
        // Invisible path (neither filled nor stroked): nothing to draw.
        return Ok(());
    }

    let local_matrix = path
        .matrix()
        .map_err(|err| PdfError::Decode(format!("cannot read path matrix: {err}")))?;
    let matrix = match parent_matrix {
        Some(parent) => local_matrix.multiply(parent),
        None => local_matrix,
    };
    let style = Style {
        stroke_color: if stroked {
            path.stroke_color().map(color_hex).unwrap_or_default()
        } else {
            String::new()
        },
        fill_color: if fill_mode != PdfPathFillMode::None {
            path.fill_color().map(color_hex).unwrap_or_default()
        } else {
            String::new()
        },
        stroke_width: if stroked {
            let raw = path
                .stroke_width()
                .map(|width| f64::from(width.value))
                .unwrap_or(0.0);
            scale_stroke_width(raw, &matrix)
        } else {
            0.0
        },
    };

    let mut subpaths = Vec::new();
    let mut current: Option<SubPath> = None;

    for segment in path.segments().transform(matrix).iter() {
        let (x, y) = segment.point();
        let (x, y) = (f64::from(x.value), f64::from(y.value));
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        // PDFium uses a bottom-left origin; normalize to the page's canonical
        // top-left space (including `/Rotate` handling).
        let (raw_x, raw_y) = space.raw_point(x, y);
        let (px, py) = space.to_canonical_point(raw_x, raw_y);
        let point = [px, py];
        let close = segment.is_close();

        match segment.segment_type() {
            PdfPathSegmentType::MoveTo => {
                if let Some(subpath) = current.replace(SubPath::new(point)) {
                    subpaths.push(subpath.finish());
                }
            }
            PdfPathSegmentType::LineTo => {
                let subpath = current.get_or_insert_with(|| SubPath::new(point));
                subpath.flush_curve();
                if !same_point(subpath.cursor, point) {
                    subpath.segments.push(SubSegment::Line {
                        from: subpath.cursor,
                        to: point,
                    });
                }
                subpath.cursor = point;
                if close {
                    subpath.closed = true;
                }
            }
            PdfPathSegmentType::BezierTo => {
                let subpath = current.get_or_insert_with(|| SubPath::new(point));
                subpath.pending_curve.push(point);
                if subpath.pending_curve.len() == 3 {
                    subpath.flush_curve();
                }
                if close {
                    subpath.closed = true;
                }
            }
            PdfPathSegmentType::Unknown => {}
        }
    }

    if let Some(subpath) = current {
        subpaths.push(subpath.finish());
    }

    for subpath in subpaths {
        emit_subpath(&subpath, &style, primitives);
    }
    Ok(())
}

/// PDFium reports `stroke_width()` in the path's local space, while the path
/// matrix (including form XObjects and the CTM captured for the object) scales
/// it. Formulas emitted through scaled paths otherwise report huge widths
/// (16-32pt) and become black blobs when rasterized.
fn scale_stroke_width(width: f64, matrix: &PdfMatrix) -> f64 {
    if !width.is_finite() || width <= 0.0 {
        return 0.0;
    }
    let a = f64::from(matrix.a());
    let b = f64::from(matrix.b());
    let c = f64::from(matrix.c());
    let d = f64::from(matrix.d());
    let scale_x = (a * a + b * b).sqrt();
    let scale_y = (c * c + d * d).sqrt();
    let scale = (scale_x + scale_y) / 2.0;
    if scale.is_finite() && scale > 0.0 {
        width * scale
    } else {
        width
    }
}

fn emit_subpath(subpath: &SubPath, style: &Style, out: &mut Vec<GraphicPrimitive>) {
    if let Some(bbox) = rectangle_bounds(subpath) {
        out.push(primitive(GraphicKind::Rect, bbox, style));
        return;
    }

    if !style.fill_color.is_empty() {
        let polygon = subpath_polygon(subpath);
        if polygon.len() >= 3 {
            if let Some(bbox) = bounds_of(&polygon) {
                let fill_style = Style {
                    stroke_color: String::new(),
                    fill_color: style.fill_color.clone(),
                    stroke_width: 0.0,
                };
                out.push(primitive_with_polyline(
                    GraphicKind::Polygon,
                    bbox,
                    &fill_style,
                    polygon,
                ));
            }
        }
    }

    if style.stroke_color.is_empty() {
        // A fill-only path is fully represented by its Polygon above; emitting
        // per-segment lines would only duplicate its outline for no renderer.
        return;
    }
    let stroke_style = Style {
        stroke_color: style.stroke_color.clone(),
        fill_color: String::new(),
        stroke_width: style.stroke_width,
    };
    for segment in &subpath.segments {
        match segment {
            SubSegment::Line { from, to } => {
                if let Some(bbox) = bounds_of(&[*from, *to]) {
                    out.push(primitive_with_polyline(
                        GraphicKind::Line,
                        bbox,
                        &stroke_style,
                        vec![*from, *to],
                    ));
                }
            }
            SubSegment::Curve { from, points } => {
                let polyline = flatten_curve(*from, points);
                if polyline.len() >= 2 {
                    if let Some(bbox) = bounds_of(&polyline) {
                        out.push(primitive_with_polyline(
                            GraphicKind::Curve,
                            bbox,
                            &stroke_style,
                            polyline,
                        ));
                    }
                }
            }
        }
    }
}

/// Closed outline of a non-rectangular sub-path for filled shapes. PDF fill
/// operators implicitly close open sub-paths, so the start point is appended
/// when the path does not already end there.
fn subpath_polygon(subpath: &SubPath) -> Vec<[f64; 2]> {
    let mut points = vec![subpath.start];
    for segment in &subpath.segments {
        match segment {
            SubSegment::Line { to, .. } => {
                if !same_point(*points.last().unwrap(), *to) {
                    points.push(*to);
                }
            }
            SubSegment::Curve {
                from,
                points: curve,
            } => {
                if !same_point(*points.last().unwrap(), *from) {
                    points.push(*from);
                }
                for &point in &flatten_curve(*from, curve)[1..] {
                    if !same_point(*points.last().unwrap(), point) {
                        points.push(point);
                    }
                }
            }
        }
    }
    if points.len() >= 2 && !same_point(*points.last().unwrap(), subpath.start) {
        points.push(subpath.start);
    }
    points
}

/// Flatten a cubic Bezier segment (`from`, three control/end points) into a
/// polyline so background rendering can trace the actual strokes instead of
/// filling the primitive's bounding box.
fn flatten_curve(from: [f64; 2], points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if points.len() < 3 {
        let mut out = vec![from];
        out.extend_from_slice(points);
        return out;
    }
    let (c1, c2, to) = (points[0], points[1], points[2]);
    const STEPS: usize = 8;
    let mut out = Vec::with_capacity(STEPS + 1);
    out.push(from);
    for step in 1..=STEPS {
        let t = step as f64 / STEPS as f64;
        let mt = 1.0 - t;
        let x = mt * mt * mt * from[0]
            + 3.0 * mt * mt * t * c1[0]
            + 3.0 * mt * t * t * c2[0]
            + t * t * t * to[0];
        let y = mt * mt * mt * from[1]
            + 3.0 * mt * mt * t * c1[1]
            + 3.0 * mt * t * t * c2[1]
            + t * t * t * to[1];
        out.push([x, y]);
    }
    out
}

fn primitive(kind: GraphicKind, bbox: BBox, style: &Style) -> GraphicPrimitive {
    GraphicPrimitive {
        kind,
        bbox,
        stroke_color: style.stroke_color.clone(),
        fill_color: style.fill_color.clone(),
        stroke_width: style.stroke_width,
        polyline: Vec::new(),
    }
}

fn primitive_with_polyline(
    kind: GraphicKind,
    bbox: BBox,
    style: &Style,
    polyline: Vec<[f64; 2]>,
) -> GraphicPrimitive {
    GraphicPrimitive {
        polyline,
        ..primitive(kind, bbox, style)
    }
}

/// Returns the bounding box of a closed, axis-aligned four-corner sub-path.
fn rectangle_bounds(subpath: &SubPath) -> Option<BBox> {
    if !subpath.closed {
        return None;
    }

    let mut points = vec![subpath.start];
    for segment in &subpath.segments {
        match segment {
            SubSegment::Line { from, to } => {
                if !same_point(*from, *points.last()?) {
                    return None;
                }
                points.push(*to);
            }
            SubSegment::Curve { .. } => return None,
        }
    }

    // Drop the explicit closing point (it repeats the sub-path start).
    if points.len() > 1 && same_point(*points.last()?, subpath.start) {
        points.pop();
    }
    if points.len() != 4 {
        return None;
    }

    let mut xs: Vec<f64> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for point in &points {
        if !xs.iter().any(|x| (x - point[0]).abs() < EPSILON) {
            xs.push(point[0]);
        }
        if !ys.iter().any(|y| (y - point[1]).abs() < EPSILON) {
            ys.push(point[1]);
        }
    }
    if xs.len() != 2 || ys.len() != 2 {
        return None;
    }

    for index in 0..4 {
        let a = points[index];
        let b = points[(index + 1) % 4];
        let dx = (a[0] - b[0]).abs();
        let dy = (a[1] - b[1]).abs();
        let horizontal = dy < EPSILON && dx > EPSILON;
        let vertical = dx < EPSILON && dy > EPSILON;
        if !horizontal && !vertical {
            return None;
        }
    }

    let x0 = xs[0].min(xs[1]);
    let x1 = xs[0].max(xs[1]);
    let y0 = ys[0].min(ys[1]);
    let y1 = ys[0].max(ys[1]);
    Some([x0, y0, x1, y1])
}

fn bounds_of(points: &[[f64; 2]]) -> Option<BBox> {
    let first = *points.first()?;
    let mut x0 = first[0];
    let mut y0 = first[1];
    let mut x1 = first[0];
    let mut y1 = first[1];
    for point in &points[1..] {
        x0 = x0.min(point[0]);
        y0 = y0.min(point[1]);
        x1 = x1.max(point[0]);
        y1 = y1.max(point[1]);
    }
    let bbox = [x0, y0, x1, y1];
    bbox.iter().all(|value| value.is_finite()).then_some(bbox)
}

fn same_point(a: [f64; 2], b: [f64; 2]) -> bool {
    (a[0] - b[0]).abs() < EPSILON && (a[1] - b[1]).abs() < EPSILON
}

fn color_hex(color: PdfColor) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        color.red(),
        color.green(),
        color.blue()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(from: [f64; 2], to: [f64; 2]) -> SubSegment {
        SubSegment::Line { from, to }
    }

    #[test]
    fn rectangle_bounds_requires_closed_axis_aligned_quad() {
        let mut rect = SubPath::new([10.0, 20.0]);
        rect.segments = vec![
            line([10.0, 20.0], [110.0, 20.0]),
            line([110.0, 20.0], [110.0, 70.0]),
            line([110.0, 70.0], [10.0, 70.0]),
            line([10.0, 70.0], [10.0, 20.0]),
        ];
        rect.closed = true;
        assert_eq!(rectangle_bounds(&rect), Some([10.0, 20.0, 110.0, 70.0]));

        // Same corners, but open: not a rectangle primitive.
        rect.closed = false;
        assert_eq!(rectangle_bounds(&rect), None);

        // Closed quad with a diagonal edge: not axis aligned.
        let mut diagonal = SubPath::new([0.0, 0.0]);
        diagonal.segments = vec![
            line([0.0, 0.0], [10.0, 0.0]),
            line([10.0, 0.0], [10.0, 10.0]),
            line([10.0, 10.0], [0.0, 10.0]),
            line([0.0, 10.0], [5.0, 20.0]),
            line([5.0, 20.0], [0.0, 0.0]),
        ];
        diagonal.closed = true;
        assert_eq!(rectangle_bounds(&diagonal), None);
    }

    #[test]
    fn stroke_width_scales_with_path_matrix() {
        let matrix = PdfMatrix::new(0.03, 0.0, 0.0, 0.03, 0.0, 0.0);
        assert!((scale_stroke_width(16.0, &matrix) - 0.48).abs() < 1e-6);
        let rotated = PdfMatrix::new(2.0, 0.0, 0.0, 2.0, 10.0, 20.0);
        assert!((scale_stroke_width(0.5, &rotated) - 1.0).abs() < 1e-6);
        assert_eq!(scale_stroke_width(0.0, &matrix), 0.0);
    }

    #[test]
    fn emit_subpath_carries_exact_polylines_for_line_and_curve() {
        let style = Style {
            stroke_color: "#000000".to_string(),
            fill_color: String::new(),
            stroke_width: 0.5,
        };
        let mut line = SubPath::new([10.0, 20.0]);
        line.segments.push(line_segment([10.0, 20.0], [30.0, 40.0]));
        let mut primitives = Vec::new();
        emit_subpath(&line, &style, &mut primitives);
        assert_eq!(primitives.len(), 1);
        assert_eq!(primitives[0].kind, GraphicKind::Line);
        assert_eq!(primitives[0].polyline, vec![[10.0, 20.0], [30.0, 40.0]]);

        let mut curve = SubPath::new([0.0, 0.0]);
        curve.segments.push(SubSegment::Curve {
            from: [0.0, 0.0],
            points: vec![[0.0, 10.0], [10.0, 10.0], [10.0, 0.0]],
        });
        let mut curve_primitives = Vec::new();
        emit_subpath(&curve, &style, &mut curve_primitives);
        assert_eq!(curve_primitives.len(), 1);
        let primitive = &curve_primitives[0];
        assert_eq!(primitive.kind, GraphicKind::Curve);
        assert!(primitive.polyline.len() >= 5);
        assert_eq!(primitive.polyline[0], [0.0, 0.0]);
        assert_eq!(*primitive.polyline.last().unwrap(), [10.0, 0.0]);
        // The flattened curve stays inside the cubic's control hull.
        assert!(primitive
            .polyline
            .iter()
            .all(|p| p[0] >= -0.001 && p[0] <= 10.001 && p[1] >= -0.001 && p[1] <= 10.001));
    }

    #[test]
    fn fill_only_subpath_emits_single_polygon_instead_of_segments() {
        let style = Style {
            stroke_color: String::new(),
            fill_color: "#3366CC".to_string(),
            stroke_width: 0.0,
        };
        let mut triangle = SubPath::new([0.0, 0.0]);
        triangle.segments = vec![
            line([0.0, 0.0], [30.0, 0.0]),
            line([30.0, 0.0], [15.0, 20.0]),
            line([15.0, 20.0], [0.0, 0.0]),
        ];
        triangle.closed = true;
        let mut primitives = Vec::new();
        emit_subpath(&triangle, &style, &mut primitives);
        assert_eq!(primitives.len(), 1);
        assert_eq!(primitives[0].kind, GraphicKind::Polygon);
        assert_eq!(primitives[0].fill_color, "#3366CC");
        assert!(primitives[0].stroke_color.is_empty());
        assert_eq!(primitives[0].polyline.len(), 4);
        assert_eq!(primitives[0].polyline[0], [0.0, 0.0]);
        assert_eq!(*primitives[0].polyline.last().unwrap(), [0.0, 0.0]);
    }

    #[test]
    fn filled_and_stroked_subpath_keeps_polygon_and_separate_strokes() {
        let style = Style {
            stroke_color: "#000000".to_string(),
            fill_color: "#FFCC00".to_string(),
            stroke_width: 1.0,
        };
        let mut triangle = SubPath::new([0.0, 0.0]);
        triangle.segments = vec![
            line([0.0, 0.0], [30.0, 0.0]),
            line([30.0, 0.0], [15.0, 20.0]),
            line([15.0, 20.0], [0.0, 0.0]),
        ];
        triangle.closed = true;
        let mut primitives = Vec::new();
        emit_subpath(&triangle, &style, &mut primitives);
        assert_eq!(primitives.len(), 4);
        assert_eq!(primitives[0].kind, GraphicKind::Polygon);
        assert_eq!(primitives[0].fill_color, "#FFCC00");
        assert!(primitives[0].stroke_color.is_empty());
        for stroke in &primitives[1..] {
            assert_eq!(stroke.kind, GraphicKind::Line);
            assert_eq!(stroke.stroke_color, "#000000");
            // Fill is carried once by the polygon; stroke segments must not
            // make background renderers fill each short segment separately.
            assert!(stroke.fill_color.is_empty());
        }
    }

    fn line_segment(from: [f64; 2], to: [f64; 2]) -> SubSegment {
        SubSegment::Line { from, to }
    }

    #[test]
    fn finish_flushes_curve_and_adds_closing_line() {
        let mut subpath = SubPath::new([0.0, 0.0]);
        subpath.pending_curve = vec![[1.0, 2.0], [2.0, 2.0], [3.0, 0.0]];
        subpath.closed = true;
        let subpath = subpath.finish();

        assert_eq!(subpath.segments.len(), 2);
        match &subpath.segments[0] {
            SubSegment::Curve { from, points } => {
                assert_eq!(*from, [0.0, 0.0]);
                assert_eq!(points, &vec![[1.0, 2.0], [2.0, 2.0], [3.0, 0.0]]);
            }
            SubSegment::Line { .. } => panic!("expected curve"),
        }
        match &subpath.segments[1] {
            SubSegment::Line { from, to } => {
                assert_eq!(*from, [3.0, 0.0]);
                assert_eq!(*to, [0.0, 0.0]);
            }
            SubSegment::Curve { .. } => panic!("expected closing line"),
        }
    }
}
