//! UniDoc document model and JSON contract (`pdftoall-document/1`).
//!
//! Mirrors the Python model in PdfToAll (`pdftoall.model`) field by field:
//! PDF points, top-left origin, 1-based page numbers, snake_case JSON keys.
//! Empty strings, empty vectors, `None`, zeros and `false` are omitted from
//! serialized JSON, except for the fields that are always mandatory.

#![forbid(unsafe_code)]

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

mod ocr_text;
pub use ocr_text::normalize_ocr_line_text;

/// PDF-point bounding box: `[x0, top, x1, bottom]` (top-left origin).
pub type BBox = [f64; 4];

/// Identifier of the JSON contract produced by this engine.
pub const SCHEMA: &str = "pdftoall-document/1";

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
}

fn is_zero_bbox(bbox: &BBox) -> bool {
    bbox.iter().all(|value| *value == 0.0)
}

/// Base64 (standard alphabet, padded) serde adapter for raw image bytes.
mod base64_bytes {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S>(data: &Vec<u8>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&STANDARD.encode(data))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let encoded = String::deserialize(deserializer)?;
        STANDARD
            .decode(encoded.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

/// Kind of a logical page block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Heading,
    #[default]
    Paragraph,
    Bullet,
    Table,
    Caption,
    Image,
    Footer,
}

/// Styled span inside a visual line or table cell.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TextRun {
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub font_name: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub font_size: f64,
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub underline: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
}

/// One visual text line with PDF geometry and styling.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TextLine {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "is_zero_bbox")]
    pub bbox: BBox,
    /// Baseline y coordinate (top-left origin) of the line; `0.0` when not
    /// reported by the extractor.
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub baseline: f64,
    /// For a list-item line whose first glyph is a bullet symbol: x of the
    /// first body glyph after the marker (used to place an exact tab gap).
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub marker_body_x: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub font_size: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub font_name: String,
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<TextRun>,
}

/// Optional geometry/style metadata for one table grid cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableCell {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<BBox>,
    pub rowspan: u32,
    pub colspan: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fill: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub font_name: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub font_size: f64,
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub align: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub pad_left: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub pad_right: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub pad_top: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub pad_bottom: f64,
    /// Vertical alignment of cell content (`top|center|bottom`); for rotated
    /// text this is the Word `w:vAlign` across the cell width.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub valign: String,
    /// Baseline-to-baseline distance for multi-line cell text (points).
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub line_pitch: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub rotation: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<TextRun>,
}

impl Default for TableCell {
    fn default() -> Self {
        Self {
            text: String::new(),
            bbox: None,
            rowspan: 1,
            colspan: 1,
            fill: String::new(),
            color: String::new(),
            font_name: String::new(),
            font_size: 0.0,
            bold: false,
            italic: false,
            align: String::new(),
            pad_left: 0.0,
            pad_right: 0.0,
            pad_top: 0.0,
            pad_bottom: 0.0,
            valign: String::new(),
            line_pitch: 0.0,
            rotation: 0.0,
            runs: Vec::new(),
        }
    }
}

/// Table with plain text rows and optional geometry/style metadata.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Table {
    pub rows: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<BBox>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub col_edges: Vec<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub row_edges: Vec<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<Vec<Option<TableCell>>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub border_color: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub border_width: f64,
}

/// Raster image bitmap carried as base64 in JSON (`data_b64`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageAsset {
    #[serde(rename = "data_b64", with = "base64_bytes")]
    pub data: Vec<u8>,
    pub ext: String,
    pub width: u32,
    pub height: u32,
}

/// Logical block of a page (heading, paragraph, bullet, table, image, ...).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Block {
    pub kind: BlockKind,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    pub bbox: BBox,
    #[serde(skip_serializing_if = "is_zero_u8")]
    pub level: u8,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub font_size: f64,
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<Table>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub marker: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageAsset>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub font_name: String,
    #[serde(skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub align: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub background: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<TextLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<TextRun>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker_bbox: Option<BBox>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker_body_bbox: Option<BBox>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub marker_font: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub marker_size: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub rotation: f64,
    #[serde(skip_serializing_if = "is_false")]
    pub ocr_line: bool,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub space_before: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub space_after: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub first_line_indent: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub tab_stop: f64,
}

impl Block {
    /// Create a block of `kind` with `bbox` and all other fields defaulted.
    pub fn new(kind: BlockKind, bbox: BBox) -> Self {
        Self {
            kind,
            bbox,
            ..Self::default()
        }
    }

    /// Create a paragraph block with `text` and `bbox`.
    pub fn paragraph(text: impl Into<String>, bbox: BBox) -> Self {
        Self {
            kind: BlockKind::Paragraph,
            text: text.into(),
            bbox,
            ..Self::default()
        }
    }
}

/// One page: size in PDF points, logical blocks, furniture and background layer.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    pub number: usize,
    pub width: f64,
    pub height: f64,
    pub blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub furniture: Vec<Block>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<ImageAsset>,
}

/// Parsed document: the root object of the `pdftoall-document/1` JSON contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Document {
    pub schema: String,
    pub engine: String,
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "is_false")]
    pub scanned: bool,
    pub pages: Vec<Page>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            schema: SCHEMA.to_string(),
            engine: String::new(),
            source: String::new(),
            title: String::new(),
            scanned: false,
            pages: Vec::new(),
        }
    }
}

impl Document {
    /// Create an empty document with `schema = SCHEMA`, given engine and source.
    pub fn new(engine: &str, source: &str) -> Self {
        Self {
            engine: engine.to_string(),
            source: source.to_string(),
            ..Self::default()
        }
    }
}
