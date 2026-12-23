use std::path::PathBuf;
use unidoc_pdf::{GraphicKind, PdfDoc, PdfError};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn extracts_vector_table_lines_and_rects() {
    let pdf = PdfDoc::open(&fixture("corpus/03_tables.pdf")).unwrap();
    let graphics = pdf.graphics(0).unwrap();
    assert!(
        graphics
            .iter()
            .filter(|g| g.kind == GraphicKind::Line)
            .count()
            >= 10
    );
    assert!(graphics
        .iter()
        .any(|g| !g.stroke_color.is_empty() || !g.fill_color.is_empty()));
    let (w, h) = pdf.page_size(0).unwrap();
    assert!(graphics.iter().all(|g| g.bbox[0] >= -1.0
        && g.bbox[2] <= w + 1.0
        && g.bbox[1] >= -1.0
        && g.bbox[3] <= h + 1.0));
}

#[test]
fn extracts_embedded_scan_image() {
    let pdf = PdfDoc::open(&fixture("corpus/06_scan_english.pdf")).unwrap();
    let images = pdf.images(0).unwrap();
    assert_eq!(images.len(), 1);
    let img = &images[0];
    assert!(img.width > 100 && img.height > 100);
    let decoded = image::load_from_memory(&img.png).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (img.width, img.height));
    assert!(img.bbox[2] > 500.0);
}

#[test]
fn sample_has_no_raster_images_and_region_render_is_smaller() {
    let pdf = PdfDoc::open(&fixture("quarterly-review.pdf")).unwrap();
    assert!(pdf.images(0).unwrap().is_empty());
    let full = pdf
        .render_region(0, [0.0, 0.0, 595.0, 842.0], 72.0)
        .unwrap();
    let part = pdf
        .render_region(0, [50.0, 50.0, 250.0, 150.0], 72.0)
        .unwrap();
    assert!(part.width() < full.width() / 2 && part.height() < full.height() / 4);
}

#[test]
fn table_graphics_have_filled_rects_and_stroked_lines() {
    let pdf = PdfDoc::open(&fixture("corpus/03_tables.pdf")).unwrap();
    let graphics = pdf.graphics(0).unwrap();

    let rects: Vec<_> = graphics
        .iter()
        .filter(|g| g.kind == GraphicKind::Rect)
        .collect();
    assert_eq!(rects.len(), 2, "filled header rectangles: {rects:?}");
    assert!(rects
        .iter()
        .all(|r| r.fill_color == "#1F2937" && r.stroke_color.is_empty() && r.stroke_width == 0.0));

    let lines: Vec<_> = graphics
        .iter()
        .filter(|g| g.kind == GraphicKind::Line)
        .collect();
    assert_eq!(lines.len(), 20, "table grid lines");
    assert!(lines.iter().all(|l| l.stroke_color == "#64748B"
        && l.fill_color.is_empty()
        && (l.stroke_width - 0.5).abs() < 1e-6));

    // Top rule of the first table, in top-left page points.
    assert!(lines.iter().any(|l| {
        (l.bbox[0] - 123.307).abs() < 0.01
            && (l.bbox[1] - 130.0).abs() < 0.01
            && (l.bbox[2] - 471.969).abs() < 0.01
            && (l.bbox[3] - 130.0).abs() < 0.01
    }));
}

#[test]
fn region_render_matches_cropped_full_page_and_validates_input() {
    let pdf = PdfDoc::open(&fixture("quarterly-review.pdf")).unwrap();
    let full = pdf.render(0, 72.0).unwrap();
    let region = pdf
        .render_region(0, [50.0, 50.0, 250.0, 150.0], 72.0)
        .unwrap();
    assert_eq!((region.width(), region.height()), (200, 100));
    for (x, y, pixel) in region.enumerate_pixels() {
        assert_eq!(
            pixel.0,
            full.get_pixel(50 + x, 50 + y).0,
            "region pixel mismatch at ({x}, {y})"
        );
    }

    // A region entirely outside the page is plain white paper.
    let outside = pdf
        .render_region(0, [-100.0, 100.0, -10.0, 200.0], 72.0)
        .unwrap();
    assert_eq!((outside.width(), outside.height()), (90, 100));
    assert!(outside.pixels().all(|pixel| pixel.0 == [255, 255, 255]));

    // 144 dpi doubles both pixel dimensions.
    let scaled = pdf
        .render_region(0, [100.0, 100.0, 200.0, 200.0], 144.0)
        .unwrap();
    assert_eq!((scaled.width(), scaled.height()), (200, 200));

    assert!(matches!(
        pdf.render_region(0, [10.0, 10.0, 10.0, 20.0], 72.0),
        Err(PdfError::Render(_))
    ));
    assert!(matches!(
        pdf.render_region(0, [10.0, 20.0, 10.0, 10.0], 72.0),
        Err(PdfError::Render(_))
    ));
    assert!(matches!(
        pdf.render_region(0, [f64::NAN, 0.0, 10.0, 10.0], 72.0),
        Err(PdfError::Render(_))
    ));
    assert!(matches!(
        pdf.render_region(0, [0.0, 0.0, 10.0, 10.0], 0.0),
        Err(PdfError::Render(_))
    ));
    assert!(matches!(
        pdf.render_region(3, [0.0, 0.0, 10.0, 10.0], 72.0),
        Err(PdfError::Page(_))
    ));
}

#[test]
fn scan_image_png_contains_visible_pixels_and_bad_pages_error() {
    let pdf = PdfDoc::open(&fixture("corpus/05_scan_cyrillic.pdf")).unwrap();
    let images = pdf.images(0).unwrap();
    assert_eq!(images.len(), 1);
    let image = &images[0];
    assert_eq!((image.width, image.height), (1190, 1684));
    let decoded = image::load_from_memory(&image.png).unwrap().to_rgb8();
    assert_eq!(
        (decoded.width(), decoded.height()),
        (image.width, image.height)
    );
    assert!(decoded.pixels().any(|pixel| pixel.0 != [255, 255, 255]));

    assert!(matches!(pdf.graphics(0), Ok(ref graphics) if graphics.is_empty()));
    assert!(matches!(pdf.graphics(9), Err(PdfError::Page(_))));
    assert!(matches!(pdf.images(9), Err(PdfError::Page(_))));
}
