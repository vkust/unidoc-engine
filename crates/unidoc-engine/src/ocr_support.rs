//! Helpers shared by the PDF and standalone-image OCR pipelines: running the
//! raster-table/OCR block layout, detecting whether any text was found, and
//! encoding RGB frames as PNG assets.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, RgbImage};
use unidoc_layout::ocr_layout::{ocr_blocks, ocr_text_lines, OcrLayoutContext, OcrLineInput};
use unidoc_layout::ocr_tables::detect_raster_tables;
use unidoc_model::{Block, ImageAsset, TextLine};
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
