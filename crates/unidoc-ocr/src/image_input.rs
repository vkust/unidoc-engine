//! Decode image files into RGB8 frames for the OCR pipeline.
//!
//! Supported formats: PNG, JPEG, WebP, BMP, GIF (all frames) and TIFF
//! (all IFDs via the `tiff` crate: 8/16-bit RGB/RGBA/Gray/GrayA, 1-bit
//! bilevel Group4/PackBits/LZW and packed Gray 2..=7 bits). Group3/Fax3
//! compression and palette-indexed TIFF are rejected by the `tiff` crate with
//! a clear unsupported format error. Decoding never panics on bad input:
//! every failure becomes `OcrError::Image`.
//!
//! Rules:
//! - EXIF orientation (JPEG/TIFF) is applied: 1/0 as-is, 2 flip horizontal,
//!   3 rotate 180, 4 flip vertical, 5 transpose, 6 rotate 90 CW,
//!   7 transverse, 8 rotate 90 CCW.
//! - Alpha channels (RGBA/LA or paletted with transparency) are blended
//!   onto an opaque white background; the result is always RGB8.
//! - `original` is kept only for a single-frame, opaque PNG/JPEG with no
//!   EXIF rotation (orientation 1 or absent); otherwise the caller should
//!   re-encode `rgb` as PNG.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use image::codecs::gif::GifDecoder;
use image::imageops;
use image::{AnimationDecoder, ImageFormat, Rgb, RgbImage, RgbaImage};
use tiff::decoder::DecodingResult;
use tiff::ColorType;

use crate::OcrError;

/// Original file bytes, kept when they can be reused without re-encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginalBytes {
    /// Raw bytes of the source PNG or JPEG file.
    pub bytes: Vec<u8>,
    /// File extension for the encoded bytes: `"png"` or `"jpg"`.
    pub ext: String,
}

/// One decoded image frame: RGB8 pixels plus optional original bytes.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    /// Decoded pixels with EXIF orientation applied and alpha flattened
    /// onto white.
    pub rgb: RgbImage,
    /// Original bytes when the source can be embedded unchanged
    /// (single-frame opaque PNG/JPEG without EXIF rotation), else `None`.
    pub original: Option<OriginalBytes>,
}

impl DecodedFrame {
    /// Pixel-space bounds `[0, 0, width, height]` of the frame.
    ///
    /// Units are image pixels, not PDF points; callers scale them to the
    /// page box when building `unidoc_model` blocks.
    pub fn pixel_bbox(&self) -> unidoc_model::BBox {
        let (width, height) = self.rgb.dimensions();
        [0.0, 0.0, f64::from(width), f64::from(height)]
    }
}

/// Decode an image file into one frame per page/frame.
///
/// Multi-page TIFF and multi-frame GIF produce one [`DecodedFrame`] per
/// frame in file order with `original = None`. All failures are reported as
/// [`OcrError::Image`] with a message that includes the file path.
pub fn decode_image_file(path: &Path) -> Result<Vec<DecodedFrame>, OcrError> {
    let bytes =
        fs::read(path).map_err(|err| OcrError::Image(format!("{}: {err}", path.display())))?;
    decode_image_bytes(&bytes)
        .map_err(|detail| OcrError::Image(format!("{}: {detail}", path.display())))
}

/// Decode in-memory image bytes; errors are plain messages without the path.
fn decode_image_bytes(bytes: &[u8]) -> Result<Vec<DecodedFrame>, String> {
    if bytes.is_empty() {
        return Err("file is empty".to_string());
    }
    let format =
        image::guess_format(bytes).map_err(|err| format!("unrecognized image format ({err})"))?;
    match format {
        ImageFormat::Tiff => decode_tiff(bytes),
        ImageFormat::Gif => decode_gif(bytes),
        _ => decode_single(bytes, format),
    }
}

/// Decode one frame of a format handled by the `image` crate (PNG, JPEG,
/// WebP, BMP and anything else it recognizes).
fn decode_single(bytes: &[u8], format: ImageFormat) -> Result<Vec<DecodedFrame>, String> {
    let decoded = image::load_from_memory_with_format(bytes, format)
        .map_err(|err| format!("invalid {format:?} data ({err})"))?;
    // EXIF orientation lives in JPEG APP1; PNG/WebP/BMP are left as-is here.
    let orientation = if format == ImageFormat::Jpeg {
        read_exif_orientation(bytes)
    } else {
        1
    };
    let has_alpha = decoded.color().has_alpha();
    let rgb = if has_alpha {
        flatten_rgba(decoded.to_rgba8())
    } else {
        decoded.to_rgb8()
    };
    let rgb = apply_orientation(rgb, orientation);

    let ext = match format {
        ImageFormat::Png => Some("png"),
        ImageFormat::Jpeg => Some("jpg"),
        _ => None,
    };
    let original = match ext {
        Some(ext) if orientation == 1 && !has_alpha => Some(OriginalBytes {
            bytes: bytes.to_vec(),
            ext: ext.to_string(),
        }),
        _ => None,
    };
    Ok(vec![DecodedFrame { rgb, original }])
}

/// Decode every frame of a GIF; GIFs always have a palette alpha channel so
/// the original file is never embedded as-is.
fn decode_gif(bytes: &[u8]) -> Result<Vec<DecodedFrame>, String> {
    let decoder =
        GifDecoder::new(Cursor::new(bytes)).map_err(|err| format!("invalid GIF data ({err})"))?;
    let frames = decoder
        .into_frames()
        .collect_frames()
        .map_err(|err| format!("invalid GIF data ({err})"))?;
    if frames.is_empty() {
        return Err("GIF contains no frames".to_string());
    }
    Ok(frames
        .into_iter()
        .map(|frame| DecodedFrame {
            rgb: flatten_rgba(frame.into_buffer()),
            original: None,
        })
        .collect())
}

/// Decode every image directory of a TIFF file in order.
fn decode_tiff(bytes: &[u8]) -> Result<Vec<DecodedFrame>, String> {
    let orientation = read_exif_orientation(bytes);
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes))
        .map_err(|err| format!("invalid TIFF data ({err})"))?;
    let mut frames = Vec::new();
    loop {
        let (width, height) = decoder
            .dimensions()
            .map_err(|err| format!("invalid TIFF frame ({err})"))?;
        let color = match decoder.colortype() {
            Ok(color) => color,
            Err(tiff::TiffError::UnsupportedError(err)) => {
                return Err(format!(
                    "unsupported TIFF pixel format ({err}); convert palette-indexed or other unsupported TIFF variants to RGB or grayscale"
                ));
            }
            Err(err) => return Err(format!("invalid TIFF frame ({err})")),
        };
        let data = decoder
            .read_image()
            .map_err(|err| format!("invalid TIFF frame ({err})"))?;
        let rgb = tiff_to_rgb(color, data, width, height)?;
        frames.push(DecodedFrame {
            rgb: apply_orientation(rgb, orientation),
            original: None,
        });
        if !decoder.more_images() {
            break;
        }
        decoder
            .next_image()
            .map_err(|err| format!("invalid TIFF frame ({err})"))?;
    }
    if frames.is_empty() {
        return Err("TIFF contains no frames".to_string());
    }
    Ok(frames)
}

/// Read EXIF Orientation (1..=8) from JPEG or TIFF bytes; 1 when absent or
/// unreadable, which matches the default "as stored" orientation.
fn read_exif_orientation(bytes: &[u8]) -> u32 {
    let mut cursor = Cursor::new(bytes);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut cursor) else {
        return 1;
    };
    let value = exif
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|field| field.value.get_uint(0))
        .unwrap_or(1);
    if (1..=8).contains(&value) {
        value
    } else {
        1
    }
}

/// Apply an EXIF orientation transform to an RGB image.
fn apply_orientation(image: RgbImage, orientation: u32) -> RgbImage {
    match orientation {
        2 => imageops::flip_horizontal(&image),
        3 => imageops::rotate180(&image),
        4 => imageops::flip_vertical(&image),
        5 => imageops::flip_horizontal(&imageops::rotate90(&image)),
        6 => imageops::rotate90(&image),
        7 => imageops::flip_vertical(&imageops::rotate90(&image)),
        8 => imageops::rotate270(&image),
        _ => image,
    }
}

/// Blend one color channel over opaque white: `c * a + 255 * (1 - a)`.
fn blend_channel(channel: u8, alpha: u8) -> u8 {
    let a = u32::from(alpha);
    ((u32::from(channel) * a + 255 * (255 - a) + 127) / 255) as u8
}

/// Flatten RGBA pixels onto white, returning packed RGB8 bytes.
fn flatten_rgba_bytes(data: &[u8], pixels: usize) -> Result<Vec<u8>, String> {
    if data.len() != pixels * 4 {
        return Err("RGBA pixel data has unexpected size".to_string());
    }
    let mut out = Vec::with_capacity(pixels * 3);
    let (pixels4, _) = data.as_chunks::<4>();
    for px in pixels4 {
        out.push(blend_channel(px[0], px[3]));
        out.push(blend_channel(px[1], px[3]));
        out.push(blend_channel(px[2], px[3]));
    }
    Ok(out)
}

/// Flatten an RGBA image onto white.
fn flatten_rgba(image: RgbaImage) -> RgbImage {
    let (width, height) = image.dimensions();
    let mut out = RgbImage::new(width, height);
    for (dst, src) in out.pixels_mut().zip(image.pixels()) {
        let [r, g, b, a] = src.0;
        *dst = Rgb([
            blend_channel(r, a),
            blend_channel(g, a),
            blend_channel(b, a),
        ]);
    }
    out
}

fn high_byte(value: u16) -> u8 {
    (value >> 8) as u8
}

fn rgb_from_bytes(data: Vec<u8>, pixels: usize) -> Result<Vec<u8>, String> {
    if data.len() != pixels * 3 {
        return Err("RGB pixel data has unexpected size".to_string());
    }
    Ok(data)
}

fn gray_from_bytes(data: Vec<u8>, pixels: usize) -> Result<Vec<u8>, String> {
    if data.len() != pixels {
        return Err("grayscale pixel data has unexpected size".to_string());
    }
    let mut out = Vec::with_capacity(pixels * 3);
    for g in data {
        out.extend_from_slice(&[g, g, g]);
    }
    Ok(out)
}

fn graya_from_bytes(data: Vec<u8>, pixels: usize) -> Result<Vec<u8>, String> {
    if data.len() != pixels * 2 {
        return Err("gray+alpha pixel data has unexpected size".to_string());
    }
    let mut out = Vec::with_capacity(pixels * 3);
    let (pixels2, _) = data.as_chunks::<2>();
    for px in pixels2 {
        let g = blend_channel(px[0], px[1]);
        out.extend_from_slice(&[g, g, g]);
    }
    Ok(out)
}

/// Expand packed grayscale samples (`Gray(1)` bilevel / Gray(2..=7)) from
/// the TIFF crate's row-padded bit buffer into RGB8 (0..=255 scaled).
fn gray_bits_from_bytes(
    data: Vec<u8>,
    width: u32,
    height: u32,
    bits: u8,
) -> Result<Vec<u8>, String> {
    if bits == 0 || bits > 8 {
        return Err(format!("unsupported packed grayscale TIFF depth {bits}"));
    }
    let w = width as usize;
    let h = height as usize;
    let pixels = w
        .checked_mul(h)
        .ok_or_else(|| "TIFF dimensions are too large".to_string())?;
    let row_bytes = w
        .checked_mul(bits as usize)
        .ok_or_else(|| "TIFF dimensions are too large".to_string())?
        .div_ceil(8);
    let expected = row_bytes
        .checked_mul(h)
        .ok_or_else(|| "TIFF dimensions are too large".to_string())?;
    if data.len() != expected {
        return Err(format!(
            "packed grayscale TIFF buffer has unexpected size: expected {expected}, got {}",
            data.len()
        ));
    }
    let max = (1u32 << bits) - 1;
    let mut out = Vec::with_capacity(pixels.saturating_mul(3));
    for y in 0..h {
        let row = &data[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..w {
            let bit_pos = x * bits as usize;
            let mut value = 0u32;
            for bit in 0..bits as usize {
                let pos = bit_pos + bit;
                let bit_value = (row[pos / 8] >> (7 - (pos % 8))) & 1;
                value = (value << 1) | u32::from(bit_value);
            }
            let gray = ((value * 255 + max / 2) / max) as u8;
            out.extend_from_slice(&[gray, gray, gray]);
        }
    }
    Ok(out)
}

/// Convert one decoded TIFF frame (1/2/4/7-bit packed or 8/16-bit RGB, RGBA,
/// Gray or GrayA) to RGB8.
fn tiff_to_rgb(
    color: ColorType,
    data: DecodingResult,
    width: u32,
    height: u32,
) -> Result<RgbImage, String> {
    let pixels = width as usize * height as usize;
    let packed = match (color, data) {
        (ColorType::RGB(8), DecodingResult::U8(v)) => rgb_from_bytes(v, pixels)?,
        (ColorType::RGBA(8), DecodingResult::U8(v)) => flatten_rgba_bytes(&v, pixels)?,
        (ColorType::Gray(8), DecodingResult::U8(v)) => gray_from_bytes(v, pixels)?,
        (ColorType::GrayA(8), DecodingResult::U8(v)) => graya_from_bytes(v, pixels)?,
        (ColorType::Gray(bits), DecodingResult::U8(v)) if bits > 0 && bits < 8 => {
            gray_bits_from_bytes(v, width, height, bits)?
        }
        (ColorType::RGB(16), DecodingResult::U16(v)) => {
            rgb_from_bytes(v.into_iter().map(high_byte).collect(), pixels)?
        }
        (ColorType::RGBA(16), DecodingResult::U16(v)) => {
            let bytes: Vec<u8> = v.into_iter().map(high_byte).collect();
            flatten_rgba_bytes(&bytes, pixels)?
        }
        (ColorType::Gray(16), DecodingResult::U16(v)) => {
            gray_from_bytes(v.into_iter().map(high_byte).collect(), pixels)?
        }
        (ColorType::GrayA(16), DecodingResult::U16(v)) => {
            graya_from_bytes(v.into_iter().map(high_byte).collect(), pixels)?
        }
        (color, _) => return Err(format!("unsupported TIFF pixel format {color:?}")),
    };
    RgbImage::from_raw(width, height, packed)
        .ok_or_else(|| "TIFF pixel data has unexpected size".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn red(value: u8) -> [u8; 3] {
        [value, 0, 0]
    }

    fn sample() -> RgbImage {
        // 2x3 with unique red values: A..F = 1..6, left-to-right top-to-bottom.
        RgbImage::from_fn(2, 3, |x, y| Rgb([(y * 2 + x + 1) as u8, 0, 0]))
    }

    fn rows(image: &RgbImage) -> Vec<Vec<[u8; 3]>> {
        let (w, h) = image.dimensions();
        (0..h)
            .map(|y| (0..w).map(|x| image.get_pixel(x, y).0).collect())
            .collect()
    }

    fn grid(values: &[&[u8]]) -> Vec<Vec<[u8; 3]>> {
        values
            .iter()
            .map(|row| row.iter().map(|&v| red(v)).collect())
            .collect()
    }

    #[test]
    fn all_exif_orientations_apply_expected_transforms() {
        // Source:
        //   A B     1 2
        //   C D  =  3 4
        //   E F     5 6
        let cases: [(u32, Vec<Vec<[u8; 3]>>); 9] = [
            // 0 and 1: as stored.
            (0, grid(&[&[1, 2], &[3, 4], &[5, 6]])),
            (1, grid(&[&[1, 2], &[3, 4], &[5, 6]])),
            // 2: flip horizontal.
            (2, grid(&[&[2, 1], &[4, 3], &[6, 5]])),
            // 3: rotate 180.
            (3, grid(&[&[6, 5], &[4, 3], &[2, 1]])),
            // 4: flip vertical.
            (4, grid(&[&[5, 6], &[3, 4], &[1, 2]])),
            // 5: transpose (across the main diagonal).
            (5, grid(&[&[1, 3, 5], &[2, 4, 6]])),
            // 6: rotate 90 degrees clockwise.
            (6, grid(&[&[5, 3, 1], &[6, 4, 2]])),
            // 7: transverse (across the anti-diagonal).
            (7, grid(&[&[6, 4, 2], &[5, 3, 1]])),
            // 8: rotate 90 degrees counter-clockwise.
            (8, grid(&[&[2, 4, 6], &[1, 3, 5]])),
        ];
        for (orientation, expected) in cases {
            let transformed = apply_orientation(sample(), orientation);
            assert_eq!(rows(&transformed), expected, "orientation {orientation}");
        }
    }

    #[test]
    fn flatten_blends_alpha_onto_white() {
        let blended = flatten_rgba_bytes(&[255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0, 128], 3).unwrap();
        assert_eq!(blended, vec![255, 0, 0, 255, 255, 255, 127, 127, 127]);
    }
}
