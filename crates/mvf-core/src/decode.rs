use std::io::Cursor;

use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::stage0::{self, Stage0Result};
use crate::types::{ImageFormat, LimitsConfig, MvfError};

/// Decoded non-premultiplied straight 8-bit RGBA image before EXIF orientation or color baking.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Straight (non-premultiplied) 8-bit RGBA buffer of exact length `width * height * 4`.
    pub rgba: Vec<u8>,
    /// True when the input JPEG was decoded from CMYK via zune-jpeg's RGB path.
    pub input_was_cmyk: bool,
}

/// Deterministic integer rounding from 16-bit PNG sample to 8-bit sample.
/// Strictly replaces `png::Transformations::STRIP_16` (which truncates).
#[inline]
pub const fn round_u16_to_u8(v: u16) -> u8 {
    (((v as u32) * 255 + 32_768) / 65_535) as u8
}

/// Scales sub-byte grayscale sample (1, 2, or 4 bits) to exact 8-bit `[0..=255]`.
#[inline]
const fn scale_subbyte_gray(sample: u8, bit_depth: u8) -> u8 {
    match bit_depth {
        1 => sample * 255,
        2 => sample * 85,
        4 => sample * 17,
        _ => sample,
    }
}

/// Extracts an MSB-first packed sample from a PNG scanline for bit depths 1, 2, or 4.
#[inline]
fn extract_packed_sample(row: &[u8], x: usize, bit_depth: u8) -> u8 {
    match bit_depth {
        1 => {
            let byte = row[x >> 3];
            let shift = 7 - (x & 7);
            (byte >> shift) & 0x01
        }
        2 => {
            let byte = row[x >> 2];
            let shift = 6 - ((x & 3) << 1);
            (byte >> shift) & 0x03
        }
        4 => {
            let byte = row[x >> 1];
            let shift = 4 - ((x & 1) << 2);
            (byte >> shift) & 0x0F
        }
        _ => row[x],
    }
}

/// Decodes the clean container slice `&input[..stage0.structural.clean_container_bytes]` into
/// non-premultiplied straight 8-bit RGBA, preserving RGB of `alpha == 0` pixels for X-Ray.
pub fn decode_to_straight_rgba(
    input: &[u8],
    stage0: &Stage0Result,
    limits: &LimitsConfig,
) -> Result<DecodedImage, MvfError> {
    let clean_end = stage0.structural.clean_container_bytes;
    let clean_slice = input
        .get(..clean_end)
        .ok_or_else(|| MvfError::CorruptContainer("clean container bounds invalid".to_string()))?;

    match stage0.structural.format {
        ImageFormat::Png => decode_png(clean_slice, stage0, limits),
        ImageFormat::Jpeg => decode_jpeg(clean_slice, stage0, limits),
    }
}

fn decode_png(
    clean_slice: &[u8],
    stage0: &Stage0Result,
    limits: &LimitsConfig,
) -> Result<DecodedImage, MvfError> {
    let mut png_limits = png::Limits::default();
    // Generous but bounded limit: 16-bit RGBA = 8 bytes/pixel + decoder overhead.
    png_limits.bytes = (limits.max_pixels as usize)
        .saturating_mul(8)
        .saturating_add(4 * 1024 * 1024);

    let mut decoder = png::Decoder::new_with_limits(Cursor::new(clean_slice), png_limits);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::IDENTITY);

    let mut reader = decoder
        .read_info()
        .map_err(|e| MvfError::DecodeError(e.to_string()))?;

    let width = reader.info().width;
    let height = reader.info().height;
    let color_type = reader.info().color_type;
    let bit_depth = reader.info().bit_depth;
    let palette = reader.info().palette.as_deref().map(|p| p.to_vec());
    // Use Stage 0's raw spec-exact tRNS payload (2-byte BE u16 for Type 0, 6-byte three BE u16s
    // for Type 2, and 1-byte alpha entries for Type 3) rather than `png` crate's `info.trns`,
    // which compacts 8-bit/sub-byte Type 0/2 keys down to 1 or 3 bytes.
    let trns = stage0.raw_trns.as_deref();

    stage0::validate_dimensions(width, height, limits)?;

    let channels: usize = match color_type {
        png::ColorType::Grayscale | png::ColorType::Indexed => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
    };
    let depth_bits: usize = match bit_depth {
        png::BitDepth::One => 1,
        png::BitDepth::Two => 2,
        png::BitDepth::Four => 4,
        png::BitDepth::Eight => 8,
        png::BitDepth::Sixteen => 16,
    };

    let row_bits = (width as usize)
        .checked_mul(channels)
        .and_then(|v| v.checked_mul(depth_bits))
        .ok_or_else(|| MvfError::DecodeError("PNG row bit count overflow".to_string()))?;
    let expected_row_bytes = row_bits
        .checked_add(7)
        .ok_or_else(|| MvfError::DecodeError("PNG row byte count overflow".to_string()))?
        / 8;
    let raw_buf_len = expected_row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| MvfError::DecodeError("PNG frame buffer size overflow".to_string()))?;

    let mut raw_buf = vec![0u8; raw_buf_len];
    let out_info = reader
        .next_frame(&mut raw_buf)
        .map_err(|e| MvfError::DecodeError(e.to_string()))?;

    let w = width as usize;
    let h = height as usize;
    let stride = out_info.line_size;
    if stride < expected_row_bytes || stride.checked_mul(h).map_or(true, |n| n > raw_buf.len()) {
        return Err(MvfError::DecodeError(
            "PNG decoded frame buffer stride mismatch".to_string(),
        ));
    }

    let rgba_len = w
        .checked_mul(h)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| MvfError::DecodeError("RGBA buffer size overflow".to_string()))?;

    // Zero-copy fast path: 8-bit RGBA PNG with packed stride already matches straight RGBA layout.
    if color_type == png::ColorType::Rgba
        && bit_depth == png::BitDepth::Eight
        && stride == expected_row_bytes
        && raw_buf.len() == rgba_len
    {
        return Ok(DecodedImage {
            width,
            height,
            rgba: raw_buf,
            input_was_cmyk: false,
        });
    }

    let mut rgba = vec![0u8; rgba_len];

    match (color_type, bit_depth) {
        // Color Type 0: Grayscale (1, 2, 4, 8, 16-bit) + optional 2-byte single-key tRNS.
        (png::ColorType::Grayscale, png::BitDepth::One | png::BitDepth::Two | png::BitDepth::Four) => {
            let key = trns
                .filter(|t| t.len() >= 2)
                .map(|t| u16::from_be_bytes([t[0], t[1]]));
            let bd = depth_bits as u8;
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (x, dst_px) in dst_row.chunks_exact_mut(4).enumerate() {
                    let raw_sample = extract_packed_sample(row, x, bd);
                    let g = scale_subbyte_gray(raw_sample, bd);
                    let a = if key == Some(raw_sample as u16) { 0 } else { 255 };
                    dst_px[0] = g;
                    dst_px[1] = g;
                    dst_px[2] = g;
                    dst_px[3] = a;
                }
            }
        }
        (png::ColorType::Grayscale, png::BitDepth::Eight) => {
            let key = trns
                .filter(|t| t.len() >= 2)
                .map(|t| u16::from_be_bytes([t[0], t[1]]));
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                if let Some(k) = key {
                    for (&g, dst_px) in row.iter().zip(dst_row.chunks_exact_mut(4)) {
                        dst_px[0] = g;
                        dst_px[1] = g;
                        dst_px[2] = g;
                        dst_px[3] = if k == g as u16 { 0 } else { 255 };
                    }
                } else {
                    for (&g, dst_px) in row.iter().zip(dst_row.chunks_exact_mut(4)) {
                        dst_px[0] = g;
                        dst_px[1] = g;
                        dst_px[2] = g;
                        dst_px[3] = 255;
                    }
                }
            }
        }
        (png::ColorType::Grayscale, png::BitDepth::Sixteen) => {
            let key = trns
                .filter(|t| t.len() >= 2)
                .map(|t| u16::from_be_bytes([t[0], t[1]]));
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (src_px, dst_px) in row.chunks_exact(2).zip(dst_row.chunks_exact_mut(4)) {
                    let raw16 = u16::from_be_bytes([src_px[0], src_px[1]]);
                    let g = round_u16_to_u8(raw16);
                    let a = if key == Some(raw16) { 0 } else { 255 };
                    dst_px[0] = g;
                    dst_px[1] = g;
                    dst_px[2] = g;
                    dst_px[3] = a;
                }
            }
        }
        // Color Type 2: Truecolor RGB (8, 16-bit) + optional 6-byte single-key tRNS.
        (png::ColorType::Rgb, png::BitDepth::Eight) => {
            let key = trns.filter(|t| t.len() >= 6).map(|t| {
                (
                    u16::from_be_bytes([t[0], t[1]]),
                    u16::from_be_bytes([t[2], t[3]]),
                    u16::from_be_bytes([t[4], t[5]]),
                )
            });
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                if let Some(k) = key {
                    for (src_px, dst_px) in row.chunks_exact(3).zip(dst_row.chunks_exact_mut(4)) {
                        let r = src_px[0];
                        let g = src_px[1];
                        let b = src_px[2];
                        dst_px[0] = r;
                        dst_px[1] = g;
                        dst_px[2] = b;
                        dst_px[3] = if k == (r as u16, g as u16, b as u16) {
                            0
                        } else {
                            255
                        };
                    }
                } else {
                    for (src_px, dst_px) in row.chunks_exact(3).zip(dst_row.chunks_exact_mut(4)) {
                        dst_px[0] = src_px[0];
                        dst_px[1] = src_px[1];
                        dst_px[2] = src_px[2];
                        dst_px[3] = 255;
                    }
                }
            }
        }
        (png::ColorType::Rgb, png::BitDepth::Sixteen) => {
            let key = trns.filter(|t| t.len() >= 6).map(|t| {
                (
                    u16::from_be_bytes([t[0], t[1]]),
                    u16::from_be_bytes([t[2], t[3]]),
                    u16::from_be_bytes([t[4], t[5]]),
                )
            });
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (src_px, dst_px) in row.chunks_exact(6).zip(dst_row.chunks_exact_mut(4)) {
                    let r16 = u16::from_be_bytes([src_px[0], src_px[1]]);
                    let g16 = u16::from_be_bytes([src_px[2], src_px[3]]);
                    let b16 = u16::from_be_bytes([src_px[4], src_px[5]]);
                    let a = if key == Some((r16, g16, b16)) { 0 } else { 255 };
                    dst_px[0] = round_u16_to_u8(r16);
                    dst_px[1] = round_u16_to_u8(g16);
                    dst_px[2] = round_u16_to_u8(b16);
                    dst_px[3] = a;
                }
            }
        }
        // Color Type 3: Indexed PLTE (+ optional tRNS alpha table), 1/2/4/8-bit.
        (
            png::ColorType::Indexed,
            png::BitDepth::One | png::BitDepth::Two | png::BitDepth::Four | png::BitDepth::Eight,
        ) => {
            let pal = palette
                .as_deref()
                .ok_or_else(|| MvfError::DecodeError("indexed PNG missing PLTE chunk".to_string()))?;
            let trns_slice = trns.unwrap_or(&[]);
            let num_entries = pal.len() / 3;
            let bd = depth_bits as u8;
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (x, dst_px) in dst_row.chunks_exact_mut(4).enumerate() {
                    let idx = if bd == 8 {
                        row[x] as usize
                    } else {
                        extract_packed_sample(row, x, bd) as usize
                    };
                    if idx >= num_entries {
                        return Err(MvfError::DecodeError(format!(
                            "PLTE index {} out of range (entries={})",
                            idx, num_entries
                        )));
                    }
                    let pal_off = idx * 3;
                    let a = if idx < trns_slice.len() {
                        trns_slice[idx]
                    } else {
                        255
                    };
                    // Preserve original palette RGB even when alpha == 0 so X-Ray detects it.
                    dst_px[0] = pal[pal_off];
                    dst_px[1] = pal[pal_off + 1];
                    dst_px[2] = pal[pal_off + 2];
                    dst_px[3] = a;
                }
            }
        }
        // Color Type 4: Grayscale + Alpha (8, 16-bit).
        (png::ColorType::GrayscaleAlpha, png::BitDepth::Eight) => {
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (src_px, dst_px) in row.chunks_exact(2).zip(dst_row.chunks_exact_mut(4)) {
                    let g = src_px[0];
                    let a = src_px[1];
                    dst_px[0] = g;
                    dst_px[1] = g;
                    dst_px[2] = g;
                    dst_px[3] = a;
                }
            }
        }
        (png::ColorType::GrayscaleAlpha, png::BitDepth::Sixteen) => {
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (src_px, dst_px) in row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    let g16 = u16::from_be_bytes([src_px[0], src_px[1]]);
                    let a16 = u16::from_be_bytes([src_px[2], src_px[3]]);
                    let g = round_u16_to_u8(g16);
                    let a = round_u16_to_u8(a16);
                    dst_px[0] = g;
                    dst_px[1] = g;
                    dst_px[2] = g;
                    dst_px[3] = a;
                }
            }
        }
        // Color Type 6: RGBA (8, 16-bit).
        (png::ColorType::Rgba, png::BitDepth::Eight) => {
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                dst_row.copy_from_slice(row);
            }
        }
        (png::ColorType::Rgba, png::BitDepth::Sixteen) => {
            for y in 0..h {
                let row = &raw_buf[y * stride..y * stride + expected_row_bytes];
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (src_px, dst_px) in row.chunks_exact(8).zip(dst_row.chunks_exact_mut(4)) {
                    let r16 = u16::from_be_bytes([src_px[0], src_px[1]]);
                    let g16 = u16::from_be_bytes([src_px[2], src_px[3]]);
                    let b16 = u16::from_be_bytes([src_px[4], src_px[5]]);
                    let a16 = u16::from_be_bytes([src_px[6], src_px[7]]);
                    dst_px[0] = round_u16_to_u8(r16);
                    dst_px[1] = round_u16_to_u8(g16);
                    dst_px[2] = round_u16_to_u8(b16);
                    dst_px[3] = round_u16_to_u8(a16);
                }
            }
        }
        _ => {
            return Err(MvfError::DecodeError(format!(
                "unsupported PNG color_type={:?} bit_depth={:?}",
                color_type, bit_depth
            )));
        }
    }

    Ok(DecodedImage {
        width,
        height,
        rgba,
        input_was_cmyk: false,
    })
}

fn decode_jpeg(
    clean_slice: &[u8],
    stage0: &Stage0Result,
    limits: &LimitsConfig,
) -> Result<DecodedImage, MvfError> {
    // Fail closed immediately if Stage 0 detected a 4-component Adobe APP14 YCCK stream.
    if stage0.is_adobe_ycck {
        return Err(MvfError::UnsupportedColorSpace("YCCK".to_string()));
    }

    // Request ColorSpace::RGB (NEVER ColorSpace::RGBA for CMYK, which scrambles rows in zune-jpeg 0.5.15).
    let opts = DecoderOptions::new_safe()
        .set_max_width(limits.max_dim as usize)
        .set_max_height(limits.max_dim as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGB);

    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(clean_slice), opts);
    decoder
        .decode_headers()
        .map_err(|e| MvfError::DecodeError(format!("{:?}", e)))?;

    let input_was_cmyk = match decoder.input_colorspace() {
        Some(ColorSpace::YCCK) => {
            return Err(MvfError::UnsupportedColorSpace("YCCK".to_string()));
        }
        Some(ColorSpace::CMYK) => true,
        Some(ColorSpace::YCbCr) | Some(ColorSpace::RGB) | Some(ColorSpace::Luma) => false,
        other => {
            return Err(MvfError::UnsupportedColorSpace(format!("{:?}", other)));
        }
    };

    let (w, h) = decoder
        .dimensions()
        .ok_or_else(|| MvfError::DecodeError("missing JPEG dimensions".to_string()))?;
    let width = u32::try_from(w)
        .map_err(|_| MvfError::DecodeError("JPEG width exceeds u32".to_string()))?;
    let height = u32::try_from(h)
        .map_err(|_| MvfError::DecodeError("JPEG height exceeds u32".to_string()))?;
    stage0::validate_dimensions(width, height, limits)?;

    let decoded = decoder
        .decode()
        .map_err(|e| MvfError::DecodeError(format!("{:?}", e)))?;

    let pixel_count = w
        .checked_mul(h)
        .ok_or_else(|| MvfError::DecodeError("JPEG pixel count overflow".to_string()))?;
    let rgba_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MvfError::DecodeError("JPEG RGBA buffer overflow".to_string()))?;
    let mut rgba = vec![0u8; rgba_len];

    if decoded.len() == pixel_count.saturating_mul(3) {
        for (src, dst) in decoded.chunks_exact(3).zip(rgba.chunks_exact_mut(4)) {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2] = src[2];
            dst[3] = 255;
        }
    } else if decoded.len() == pixel_count {
        for (&y, dst) in decoded.iter().zip(rgba.chunks_exact_mut(4)) {
            dst[0] = y;
            dst[1] = y;
            dst[2] = y;
            dst[3] = 255;
        }
    } else {
        return Err(MvfError::DecodeError(format!(
            "unexpected JPEG decoded byte length {} for {}x{}",
            decoded.len(),
            w,
            h
        )));
    }

    Ok(DecodedImage {
        width,
        height,
        rgba,
        input_was_cmyk,
    })
}
