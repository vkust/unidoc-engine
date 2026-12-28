//! Helpers shared by the PDF and standalone-image OCR pipelines: running the
//! raster-table/OCR block layout, detecting whether any text was found, and
//! encoding RGB frames as PNG assets.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, RgbImage, Rgba, RgbaImage};
use unidoc_layout::ocr_layout::{ocr_blocks, ocr_text_lines, OcrLayoutContext, OcrLineInput};
use unidoc_layout::ocr_tables::detect_raster_tables;
use unidoc_model::{BBox, Block, ImageAsset, TextLine};
use unidoc_ocr::OcrLine;

use crate::EngineError;

/// Lay out OCR-recognized lines into blocks: first raster tables (whose lines
/// are consumed), then logical blocks from the remaining lines.
pub(crate) fn ocr_layout_blocks(
    image: &RgbImage,
    recognized: Vec<OcrLine>,
    ctx: &OcrLayoutContext<'_>,
) -> Vec<Block> {
    let inputs: Vec<OcrLineInput> = recognized.into_iter().map(ocr_line_input).collect();
    let (mut blocks, used) = detect_raster_tables(image, &inputs, ctx);
    let remaining = unconsumed_lines(inputs, &used);
    blocks.extend(ocr_blocks(&remaining, ctx));
    blocks
}

/// Split OCR-recognized lines of a PDF page into raster table blocks (whose
/// lines are consumed) and styled text lines, without grouping the lines into
/// blocks yet. The PDF pipeline separates running headers/footers across OCR
/// pages before classifying the remaining lines.
pub(crate) fn ocr_page_content(
    image: &RgbImage,
    recognized: Vec<OcrLine>,
    ctx: &OcrLayoutContext<'_>,
) -> (Vec<TextLine>, Vec<Block>) {
    let inputs: Vec<OcrLineInput> = recognized.into_iter().map(ocr_line_input).collect();
    let (tables, used) = detect_raster_tables(image, &inputs, ctx);
    let remaining = unconsumed_lines(inputs, &used);
    let lines = ocr_text_lines(&remaining, ctx);
    (lines, tables)
}

/// True when any block carries non-whitespace text or a table with a
/// non-empty cell.
pub(crate) fn has_text_content(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| {
        if !block.text.trim().is_empty() {
            return true;
        }
        block.table.as_ref().is_some_and(|table| {
            table
                .rows
                .iter()
                .flatten()
                .any(|cell| !cell.trim().is_empty())
        })
    })
}

/// Encode an RGB8 frame as a PNG [`ImageAsset`].
pub(crate) fn rgb_image_asset(image: &RgbImage) -> Result<ImageAsset, EngineError> {
    let mut png = Vec::new();
    DynamicImage::ImageRgb8(image.clone())
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|err| EngineError::Io(format!("cannot encode PNG: {err}")))?;
    Ok(ImageAsset {
        data: png,
        ext: "png".to_string(),
        width: image.width(),
        height: image.height(),
    })
}

fn ocr_line_input(line: OcrLine) -> OcrLineInput {
    OcrLineInput {
        text: line.text,
        bbox: line.bbox,
        quad: line.quad,
        angle: line.angle,
        confidence: line.confidence,
    }
}

fn unconsumed_lines(inputs: Vec<OcrLineInput>, used: &[usize]) -> Vec<OcrLineInput> {
    if used.is_empty() {
        return inputs;
    }
    let mut consumed = vec![false; inputs.len()];
    for &index in used {
        if let Some(slot) = consumed.get_mut(index) {
            *slot = true;
        }
    }
    inputs
        .into_iter()
        .enumerate()
        .filter_map(|(index, line)| (!consumed[index]).then_some(line))
        .collect()
}

/// Extract non-text page decorations (blue stamp, handwritten signatures,
/// printed rules and signature lines) for an OCR page as an RGBA layer.
///
/// Printed text is rendered by PdfToAll as editable Word text, so dark glyphs
/// inside the OCR line boxes are excluded from this layer; colored ink
/// (stamps, blue signatures) is kept even where it overlaps text boxes, and
/// long horizontal dark runs are kept inside text boxes because signature
/// rules cross text lines. Table regions are excluded (native tables redraw
/// their grid).
pub(crate) fn ocr_decoration_background(
    image: &RgbImage,
    text_boxes: &[BBox],
    table_boxes: &[BBox],
) -> Option<ImageAsset> {
    let (w, h) = image.dimensions();
    let (wu, hu) = (w as usize, h as usize);
    let total = wu.checked_mul(hu)?;
    if total == 0 {
        return None;
    }
    let mark_boxes = |mask: &mut Vec<bool>, boxes: &[BBox], pad: i32| {
        for bbox in boxes {
            if !bbox.iter().all(|value| value.is_finite()) {
                continue;
            }
            let x0 = ((bbox[0].floor() as i64) - i64::from(pad)).clamp(0, i64::from(w) - 1);
            let x1 = ((bbox[2].ceil() as i64) + i64::from(pad)).clamp(0, i64::from(w) - 1);
            let y0 = ((bbox[1].floor() as i64) - i64::from(pad)).clamp(0, i64::from(h) - 1);
            let y1 = ((bbox[3].ceil() as i64) + i64::from(pad)).clamp(0, i64::from(h) - 1);
            for y in y0..=y1 {
                let row = (y as usize) * wu;
                for x in x0..=x1 {
                    mask[row + x as usize] = true;
                }
            }
        }
    };
    let mut table_mask = vec![false; total];
    let mut text_mask = vec![false; total];
    mark_boxes(&mut table_mask, table_boxes, 5);
    mark_boxes(&mut text_mask, text_boxes, 1);

    let mut candidate = vec![false; total];
    let mut colored = vec![false; total];
    let mut long_h = vec![false; total];
    for y in 0..hu {
        let row = y * wu;
        let mut run_start: Option<usize> = None;
        for x in 0..wu {
            let index = row + x;
            let pixel = image.get_pixel(x as u32, y as u32);
            let r = f64::from(pixel[0]);
            let g = f64::from(pixel[1]);
            let b = f64::from(pixel[2]);
            let luma = 0.299 * r + 0.587 * g + 0.114 * b;
            let chroma = r.max(g).max(b) - r.min(g).min(b);
            let blocked = table_mask[index];
            if !blocked && chroma >= 18.0 && luma < 235.0 {
                colored[index] = true;
                candidate[index] = true;
            }
            if !blocked && !text_mask[index] && chroma < 25.0 && luma < 155.0 {
                candidate[index] = true;
            }
            let dark_run = !blocked && chroma < 30.0 && luma < 190.0;
            if dark_run {
                if run_start.is_none() {
                    run_start = Some(x);
                }
            } else if let Some(start) = run_start.take() {
                if x - start >= 45 {
                    for k in start..x {
                        long_h[row + k] = true;
                        candidate[row + k] = true;
                    }
                }
            }
        }
        if let Some(start) = run_start {
            if wu - start >= 45 {
                for k in start..wu {
                    long_h[row + k] = true;
                    candidate[row + k] = true;
                }
            }
        }
    }

    let mut visited = vec![false; total];
    let mut selected = vec![false; total];
    let mut stack: Vec<usize> = Vec::new();
    let mut members: Vec<usize> = Vec::new();
    let mut kept_count = 0usize;
    for start in 0..total {
        if !candidate[start] || visited[start] {
            continue;
        }
        visited[start] = true;
        stack.push(start);
        members.clear();
        let mut colored_count = 0usize;
        let mut long_count = 0usize;
        let mut min_x = wu;
        let mut max_x = 0usize;
        let mut min_y = hu;
        let mut max_y = 0usize;
        while let Some(index) = stack.pop() {
            members.push(index);
            if colored[index] {
                colored_count += 1;
            }
            if long_h[index] {
                long_count += 1;
            }
            let x = index % wu;
            let y = index / wu;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let neighbour = ny as usize * wu + nx as usize;
                    if visited[neighbour] || !candidate[neighbour] {
                        continue;
                    }
                    visited[neighbour] = true;
                    stack.push(neighbour);
                }
            }
        }
        let area = members.len();
        let box_w = max_x - min_x + 1;
        let box_h = max_y - min_y + 1;
        let keep = if colored_count >= 10 {
            area >= 12 && box_w * 10 <= wu * 9 && box_h * 10 <= hu * 9
        } else if long_count >= 30 {
            true
        } else {
            area >= 30
                && box_w >= 30
                && (box_w >= 6 * box_h.max(1) || box_h >= 6 * box_w || area >= 400)
                && box_w * 10 <= wu * 9
                && box_h * 10 <= hu * 9
        };
        if keep {
            for &index in &members {
                selected[index] = true;
            }
            kept_count += area;
        }
    }
    if kept_count < 20 {
        return None;
    }
    let mut output = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));
    for (index, &is_selected) in selected.iter().enumerate() {
        if !is_selected {
            continue;
        }
        let x = (index % wu) as u32;
        let y = (index / wu) as u32;
        let source = image.get_pixel(x, y);
        output.put_pixel(x, y, Rgba([source[0], source[1], source[2], 255]));
    }
    let mut png = Vec::new();
    DynamicImage::ImageRgba8(output)
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    Some(ImageAsset {
        data: png,
        ext: "png".to_string(),
        width: w,
        height: h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconsumed_lines_filters_used_indices_and_ignores_out_of_range() {
        let input = |text: &str| OcrLineInput {
            text: text.to_string(),
            bbox: [0.0, 0.0, 10.0, 10.0],
            quad: [[0.0; 2]; 4],
            angle: 0.0,
            confidence: 0.9,
        };
        let lines = vec![input("a"), input("b"), input("c")];
        let remaining = unconsumed_lines(lines.clone(), &[1, 99]);
        assert_eq!(
            remaining
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "c"]
        );
        let untouched = unconsumed_lines(lines, &[]);
        assert_eq!(untouched.len(), 3);
    }

    #[test]
    fn decoration_background_keeps_stamp_and_rule_but_not_text() {
        let mut image = RgbImage::from_pixel(200, 120, image::Rgb([255, 255, 255]));
        // Printed text inside an OCR line box.
        for y in 15..25 {
            for x in 15..25 {
                image.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        // Blue stamp overlapping the text box.
        for y in 15..25 {
            for x in 40..54 {
                image.put_pixel(x, y, image::Rgb([40, 90, 200]));
            }
        }
        // Signature rule crossing a text box (long horizontal dark run).
        for y in 23..25 {
            for x in 70..150 {
                image.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        // Isolated noise pixel outside boxes.
        image.put_pixel(180, 100, image::Rgb([0, 0, 0]));
        let text_boxes = [[10.0, 10.0, 60.0, 30.0], [65.0, 20.0, 155.0, 30.0]];
        let asset = ocr_decoration_background(&image, &text_boxes, &[]).expect("decorations");
        assert_eq!(asset.ext, "png");
        let decoded = image::load_from_memory(&asset.data)
            .expect("png")
            .to_rgba8();
        assert_eq!(decoded.get_pixel(20, 20)[3], 0, "printed text masked");
        let stamp = decoded.get_pixel(45, 20);
        assert_eq!((stamp[0], stamp[1], stamp[2], stamp[3]), (40, 90, 200, 255));
        assert_eq!(decoded.get_pixel(100, 24)[3], 255, "signature rule kept");
        assert_eq!(decoded.get_pixel(180, 100)[3], 0, "noise dropped");
    }

    #[test]
    fn text_content_check_includes_table_cells() {
        assert!(!has_text_content(&[]));
        let mut table = Block::new(unidoc_model::BlockKind::Table, [0.0, 0.0, 10.0, 10.0]);
        table.table = Some(unidoc_model::Table {
            rows: vec![vec![String::new(), "  ".to_string()]],
            ..Default::default()
        });
        assert!(!has_text_content(std::slice::from_ref(&table)));
        table.table.as_mut().unwrap().rows[0][1] = "Value".to_string();
        assert!(has_text_content(&[table]));
        assert!(has_text_content(&[Block::paragraph("Hello", [0.0; 4])]));
    }
}
