use crc32fast::Hasher as Crc32Hasher;
use miniz_oxide::inflate::stream::{inflate, InflateState};
use miniz_oxide::inflate::{decompress_to_vec_zlib_with_limit, TINFLStatus};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

use crate::color;
use crate::exif;
use crate::types::{
    ChrmInfo, CicpInfo, ColorAuthority, Finding, FindingSeverity, ImageFormat, LimitsConfig,
    MetadataCategories, MvfError, PhysInfo, PreflightOptions, ResourceEstimate, StructuralReport,
    TextChunkSummary,
};

pub const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// Maximum reasonable physical pixel density (pixels per meter) for `pHYs` preservation
/// (~254,000 DPI ceiling blocks garbage values while preserving all real print/display DPIs).
const MAX_REASONABLE_PPU: u32 = 10_000_000;

/// Per-chunk counts of color metadata chunks used for duplicate-chunk conflict reporting.
#[derive(Debug, Clone, Default)]
pub struct ColorChunkCounts {
    pub cicp: usize,
    pub iccp: usize,
    pub srgb: usize,
    pub gama: usize,
    pub chrm: usize,
}

/// Full Stage 0 output passed internally to Module 2/3.
#[derive(Debug, Clone)]
pub struct Stage0Result {
    pub structural: StructuralReport,
    pub icc_profile: Option<Vec<u8>>,
    pub raw_trns: Option<Vec<u8>>,
    pub is_adobe_ycck: bool,
    pub color_counts: ColorChunkCounts,
}

/// Computes checked pixel, decoded RGB/RGBA, and conservative peak memory estimates from header
/// dimensions and input byte length.
pub fn compute_resource_estimate(
    width: u32,
    height: u32,
    input_len: usize,
    max_peak_limit: Option<u64>,
) -> Result<ResourceEstimate, MvfError> {
    let limit_for_err = max_peak_limit.unwrap_or(u64::MAX);
    let pixel_count = (width as u64)
        .checked_mul(height as u64)
        .ok_or(MvfError::EstimatedMemoryExceeded {
            estimated: u64::MAX,
            limit: limit_for_err,
        })?;
    let decoded_rgb_bytes =
        pixel_count
            .checked_mul(3)
            .ok_or(MvfError::EstimatedMemoryExceeded {
                estimated: u64::MAX,
                limit: limit_for_err,
            })?;
    let decoded_rgba_bytes =
        pixel_count
            .checked_mul(4)
            .ok_or(MvfError::EstimatedMemoryExceeded {
                estimated: u64::MAX,
                limit: limit_for_err,
            })?;
    // Conservative upper bound: input buffer + decoded RGBA + scratch/ping-pong bleed + output.
    let working_bytes =
        decoded_rgba_bytes
            .checked_mul(4)
            .ok_or(MvfError::EstimatedMemoryExceeded {
                estimated: u64::MAX,
                limit: limit_for_err,
            })?;
    let estimated_peak_bytes = working_bytes
        .checked_add(input_len as u64)
        .ok_or(MvfError::EstimatedMemoryExceeded {
            estimated: u64::MAX,
            limit: limit_for_err,
        })?;

    if let Some(cap) = max_peak_limit {
        if estimated_peak_bytes > cap {
            return Err(MvfError::EstimatedMemoryExceeded {
                estimated: estimated_peak_bytes,
                limit: cap,
            });
        }
    }

    Ok(ResourceEstimate {
        pixel_count,
        decoded_rgb_bytes,
        decoded_rgba_bytes,
        estimated_peak_bytes,
    })
}

/// Validates image dimensions, per-axis limits, total pixels, and aspect ratio strictly in integer math.
pub fn validate_dimensions(width: u32, height: u32, limits: &LimitsConfig) -> Result<u64, MvfError> {
    if width == 0 || height == 0 {
        return Err(MvfError::CorruptContainer(
            "image width or height is zero".to_string(),
        ));
    }
    if width > limits.max_dim || height > limits.max_dim {
        return Err(MvfError::DimensionsExceeded {
            width,
            height,
            limit: limits.max_dim,
        });
    }
    if let Some(mw) = limits.max_width {
        if width > mw {
            return Err(MvfError::DimensionsExceeded {
                width,
                height,
                limit: mw,
            });
        }
    }
    if let Some(mh) = limits.max_height {
        if height > mh {
            return Err(MvfError::DimensionsExceeded {
                width,
                height,
                limit: mh,
            });
        }
    }
    let pixels = (width as u64)
        .checked_mul(height as u64)
        .ok_or(MvfError::PixelsExceeded {
            pixels: u64::MAX,
            limit: limits.max_pixels,
        })?;
    if pixels > limits.max_pixels {
        return Err(MvfError::PixelsExceeded {
            pixels,
            limit: limits.max_pixels,
        });
    }

    let min_dim = width.min(height);
    let max_dim = width.max(height);
    let max_ratio = if min_dim >= limits.long_screen_min_dim {
        limits.max_aspect_ratio_long_screen
    } else {
        limits.max_aspect_ratio
    };
    let max_allowed = (min_dim as u64).saturating_mul(max_ratio as u64);
    if (max_dim as u64) > max_allowed {
        return Err(MvfError::AspectRatioExceeded {
            width,
            height,
            max_ratio,
        });
    }

    Ok(pixels)
}

/// Computes oriented `(width, height)` after applying EXIF Orientation `1..=8`.
#[inline]
pub fn oriented_dims(width: u32, height: u32, orientation: u8) -> (u32, u32) {
    match orientation {
        5 | 6 | 7 | 8 => (height, width),
        _ => (width, height),
    }
}

#[inline]
fn starts_with_ascii_ci(slice: &[u8], prefix_lower: &[u8]) -> bool {
    if slice.len() < prefix_lower.len() {
        return false;
    }
    slice[..prefix_lower.len()]
        .iter()
        .zip(prefix_lower.iter())
        .all(|(&a, &b)| a.to_ascii_lowercase() == b)
}

fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() || haystack.len() < needle_lower.len() {
        return false;
    }
    haystack
        .windows(needle_lower.len())
        .any(|w| w.iter().zip(needle_lower.iter()).all(|(&a, &b)| a.to_ascii_lowercase() == b))
}

/// Sniffs common unsupported container formats from leading magic bytes without allocation.
pub fn sniff_unsupported_format(input: &[u8]) -> &'static str {
    if input.len() >= 12 && &input[0..4] == b"RIFF" && &input[8..12] == b"WEBP" {
        return "webp";
    }
    if input.len() >= 6 && (&input[0..6] == b"GIF87a" || &input[0..6] == b"GIF89a") {
        return "gif";
    }
    if input.len() >= 5 && &input[0..5] == b"%PDF-" {
        return "pdf";
    }
    let head_len = input.len().min(512);
    let mut head = &input[..head_len];
    if head.len() >= 3 && head[0] == 0xEF && head[1] == 0xBB && head[2] == 0xBF {
        head = &head[3..];
    }
    while let Some(&first) = head.first() {
        if matches!(first, b' ' | b'\t' | b'\r' | b'\n' | 0x0C) {
            head = &head[1..];
        } else {
            break;
        }
    }
    if starts_with_ascii_ci(head, b"<svg")
        || (starts_with_ascii_ci(head, b"<?xml") && contains_ascii_ci(head, b"<svg"))
    {
        return "svg";
    }
    "unknown"
}

/// Checks whether caller-claimed MIME type or filename extension disagrees with actual sniffed format.
pub fn check_format_mismatch(actual: ImageFormat, opts: &PreflightOptions) -> Option<Finding> {
    let mut reasons: Vec<String> = Vec::new();

    if let Some(ref raw_mime) = opts.expected_mime {
        let base_mime = raw_mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !base_mime.is_empty() {
            let expected_fmt = match base_mime.as_str() {
                "image/png" | "image/apng" => Some(ImageFormat::Png),
                "image/jpeg" | "image/jpg" | "image/pjpeg" => Some(ImageFormat::Jpeg),
                _ => None,
            };
            if expected_fmt != Some(actual) {
                reasons.push(format!("expected MIME '{}'", base_mime));
            }
        }
    }

    if let Some(ref raw_name) = opts.filename {
        let basename = raw_name
            .rsplit(|c| c == '/' || c == '\\')
            .next()
            .unwrap_or(raw_name.as_str())
            .trim();
        if let Some(dot_pos) = basename.rfind('.') {
            if dot_pos > 0 && dot_pos + 1 < basename.len() {
                let ext = basename[dot_pos + 1..].to_ascii_lowercase();
                let expected_fmt = match ext.as_str() {
                    "png" | "apng" => Some(ImageFormat::Png),
                    "jpg" | "jpeg" | "jpe" | "jfif" => Some(ImageFormat::Jpeg),
                    _ => None,
                };
                if expected_fmt != Some(actual) {
                    reasons.push(format!("filename extension '.{}'", ext));
                }
            }
        }
    }

    if reasons.is_empty() {
        None
    } else {
        Some(Finding {
            code: "FORMAT_MISMATCH".to_string(),
            severity: FindingSeverity::Warn,
            message: format!(
                "Actual format '{}' disagrees with {}",
                actual.as_str(),
                reasons.join(" and ")
            ),
        })
    }
}

/// Builds Stage 0 header-level findings using stable documented codes and severities.
pub fn build_structural_findings(
    structural: &StructuralReport,
    opts: Option<&PreflightOptions>,
) -> Vec<Finding> {
    let mut findings = Vec::new();

    if structural.has_hdr_cicp {
        let active_cicp = structural
            .cicp
            .filter(|c| c.is_hdr_transfer())
            .or_else(|| structural.icc_cicp.filter(|c| c.is_hdr_transfer()));
        let msg = match active_cicp {
            Some(c) => format!(
                "HDR transfer function detected (cICP [{}, {}, {}, {}]); cleaners fail closed to prevent tone-map loss",
                c.colour_primaries,
                c.transfer_characteristics,
                c.matrix_coefficients,
                c.video_full_range_flag
            ),
            None => "HDR transfer function detected; cleaners fail closed to prevent tone-map loss"
                .to_string(),
        };
        findings.push(Finding {
            code: "UNSUPPORTED_HDR_TRANSFER".to_string(),
            severity: FindingSeverity::Reject,
            message: msg,
        });
    }

    if let Some(pf) = opts {
        if let Some(mismatch) = check_format_mismatch(structural.format, pf) {
            findings.push(mismatch);
        }
    }

    if structural.trailing_bytes > 0 {
        findings.push(Finding {
            code: "TRAILING_BYTES".to_string(),
            severity: FindingSeverity::Warn,
            message: format!(
                "{} trailing bytes found after container end marker",
                structural.trailing_bytes
            ),
        });
    }

    if !structural.color_conflicts.is_empty() {
        findings.push(Finding {
            code: "CONFLICTING_COLOR_CHUNKS".to_string(),
            severity: FindingSeverity::Warn,
            message: format!(
                "{} specification-level color chunk conflict(s) detected",
                structural.color_conflicts.len()
            ),
        });
    }

    if structural.has_apng {
        findings.push(Finding {
            code: "APNG_DETECTED".to_string(),
            severity: FindingSeverity::Warn,
            message: "Animated PNG (APNG) chunks detected; only the static base frame is processed"
                .to_string(),
        });
    }

    if structural.has_mpf {
        findings.push(Finding {
            code: "JPEG_MPF_DETECTED".to_string(),
            severity: FindingSeverity::Warn,
            message: "JPEG APP2 Multi-Picture Format (MPF) segment detected".to_string(),
        });
    }

    if structural.exif_orientation != 1 {
        findings.push(Finding {
            code: "EXIF_ORIENTATION".to_string(),
            severity: FindingSeverity::Info,
            message: format!(
                "EXIF Orientation {} ({}x{} raw -> {}x{} upright)",
                structural.exif_orientation,
                structural.raw_width,
                structural.raw_height,
                structural.width,
                structural.height
            ),
        });
    }

    if structural.has_non_srgb_icc {
        findings.push(Finding {
            code: "NON_SRGB_ICC".to_string(),
            severity: FindingSeverity::Info,
            message: format!(
                "Non-sRGB ICC profile detected ({} bytes); will be baked to sRGB on clean",
                structural.icc_profile_bytes
            ),
        });
    }

    if structural.metadata.has_privacy_metadata() {
        let mut present: Vec<&'static str> = Vec::new();
        if structural.metadata.exif {
            present.push("exif");
        }
        if structural.metadata.gps {
            present.push("gps");
        }
        if structural.metadata.text_chunks {
            present.push("text_chunks");
        }
        if structural.metadata.xmp_or_iptc {
            present.push("xmp_or_iptc");
        }
        if structural.metadata.embedded_thumbnail {
            present.push("embedded_thumbnail");
        }
        findings.push(Finding {
            code: "PRIVACY_METADATA_PRESENT".to_string(),
            severity: FindingSeverity::Info,
            message: format!("Metadata categories present: {}", present.join(", ")),
        });
    }

    findings
}

/// Stage 0 entrypoint: identifies format and runs zero-decode framing guards and header forensics.
pub fn scan_container(input: &[u8], limits: &LimitsConfig) -> Result<Stage0Result, MvfError> {
    if input.len() > limits.max_file_bytes {
        return Err(MvfError::FileTooLarge {
            size: input.len(),
            limit: limits.max_file_bytes,
        });
    }

    let mut result = if input.len() >= 8 && input[0..8] == PNG_SIGNATURE {
        scan_png(input, limits)?
    } else if input.len() >= 2 && input[0] == 0xFF && input[1] == 0xD8 {
        scan_jpeg(input, limits)?
    } else {
        let detected = sniff_unsupported_format(input);
        return Err(MvfError::UnsupportedFormat {
            detected: detected.to_string(),
        });
    };

    let (ow, oh) = oriented_dims(
        result.structural.raw_width,
        result.structural.raw_height,
        result.structural.exif_orientation,
    );
    result.structural.width = ow;
    result.structural.height = oh;

    color::populate_color_forensics(&mut result);
    Ok(result)
}

/// Computes exact expected uncompressed scanline byte count for PNG (interlace 0 or Adam7 1).
fn compute_expected_png_raw_bytes(
    width: u32,
    height: u32,
    color_type: u8,
    bit_depth: u8,
    interlace: u8,
) -> Result<u64, MvfError> {
    let channels: u64 = match color_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => {
            return Err(MvfError::CorruptContainer(format!(
                "invalid PNG color_type {}",
                color_type
            )))
        }
    };

    let valid_depth = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        4 => matches!(bit_depth, 8 | 16),
        6 => matches!(bit_depth, 8 | 16),
        _ => false,
    };
    if !valid_depth {
        return Err(MvfError::CorruptContainer(format!(
            "invalid PNG color_type={} / bit_depth={}",
            color_type, bit_depth
        )));
    }

    let bpp = channels
        .checked_mul(bit_depth as u64)
        .ok_or_else(|| MvfError::CorruptContainer("bpp overflow".to_string()))?;

    let row_bytes_for_width = |w: u32| -> Result<u64, MvfError> {
        let bits = (w as u64)
            .checked_mul(bpp)
            .ok_or_else(|| MvfError::CorruptContainer("scanline bits overflow".to_string()))?;
        let data_bytes = bits
            .checked_add(7)
            .ok_or_else(|| MvfError::CorruptContainer("scanline ceil overflow".to_string()))?
            / 8;
        data_bytes
            .checked_add(1) // +1 PNG filter byte per scanline
            .ok_or_else(|| MvfError::CorruptContainer("scanline filter byte overflow".to_string()))
    };

    match interlace {
        0 => {
            let row = row_bytes_for_width(width)?;
            row.checked_mul(height as u64)
                .ok_or_else(|| MvfError::CorruptContainer("raw scanline size overflow".to_string()))
        }
        1 => {
            // Adam7 7-pass interlace geometry: (x_start, x_step, y_start, y_step)
            const ADAM7: [(u32, u32, u32, u32); 7] = [
                (0, 8, 0, 8),
                (4, 8, 0, 8),
                (0, 4, 4, 8),
                (2, 4, 0, 4),
                (0, 2, 2, 4),
                (1, 2, 0, 2),
                (0, 1, 1, 2),
            ];
            let mut total: u64 = 0;
            for &(xs, xstep, ys, ystep) in &ADAM7 {
                let pass_w = if width > xs {
                    (width - xs - 1) / xstep + 1
                } else {
                    0
                };
                let pass_h = if height > ys {
                    (height - ys - 1) / ystep + 1
                } else {
                    0
                };
                if pass_w == 0 || pass_h == 0 {
                    continue;
                }
                let pass_row = row_bytes_for_width(pass_w)?;
                let pass_bytes = pass_row.checked_mul(pass_h as u64).ok_or_else(|| {
                    MvfError::CorruptContainer("Adam7 pass size overflow".to_string())
                })?;
                total = total.checked_add(pass_bytes).ok_or_else(|| {
                    MvfError::CorruptContainer("Adam7 total size overflow".to_string())
                })?;
            }
            Ok(total)
        }
        _ => Err(MvfError::CorruptContainer(format!(
            "invalid PNG interlace method {}",
            interlace
        ))),
    }
}

fn scan_png(input: &[u8], limits: &LimitsConfig) -> Result<Stage0Result, MvfError> {
    let mut offset: usize = 8;
    let mut chunk_count: usize = 0;
    let mut ancillary_chunk_count: usize = 0;

    let mut saw_ihdr = false;
    let mut saw_iend = false;
    let mut iend_end_offset: usize = 0;

    let mut width: u32 = 0;
    let mut height: u32 = 0;
    let mut bit_depth: u8 = 0;
    let mut color_type: u8 = 0;
    let mut expected_raw_bytes: u64 = 0;
    let mut resources = ResourceEstimate {
        pixel_count: 0,
        decoded_rgb_bytes: 0,
        decoded_rgba_bytes: 0,
        estimated_peak_bytes: 0,
    };

    let mut idat_chunk_count: usize = 0;
    let mut total_idat_bytes: usize = 0;

    let mut is_apng = false;
    let mut has_plte = false;
    let mut has_trns = false;
    let mut has_exif = false;
    let mut has_gps = false;
    let mut has_embedded_thumbnail = false;
    let mut has_xmp_or_iptc = false;
    let mut exif_orientation: u8 = 1;

    let mut cicp: Option<CicpInfo> = None;
    let mut icc_profile: Option<Vec<u8>> = None;
    let mut raw_trns: Option<Vec<u8>> = None;
    let mut has_srgb_chunk = false;
    let mut srgb_rendering_intent: Option<u8> = None;
    let mut gama: Option<u32> = None;
    let mut chrm: Option<ChrmInfo> = None;
    let mut valid_phys: Option<PhysInfo> = None;
    let mut text_summary = TextChunkSummary::default();
    let mut color_counts = ColorChunkCounts::default();

    // Streaming zlib inflate state capped strictly at expected_raw_bytes.
    let mut inflate_state = InflateState::new_boxed(DataFormat::Zlib);
    let mut inflate_scratch = vec![0u8; 32 * 1024];
    let mut total_inflated: u64 = 0;
    let mut zlib_stream_ended = false;
    let mut inflate_corrupt = false;

    while offset < input.len() {
        let header_end = offset
            .checked_add(8)
            .ok_or_else(|| MvfError::CorruptContainer("PNG chunk offset overflow".to_string()))?;
        if header_end > input.len() {
            return Err(MvfError::CorruptContainer(
                "truncated PNG chunk header".to_string(),
            ));
        }

        let length = u32::from_be_bytes([
            input[offset],
            input[offset + 1],
            input[offset + 2],
            input[offset + 3],
        ]) as usize;
        // PNG spec mandates chunk lengths fit in 31-bit unsigned (<= 2^31 - 1).
        if length > 0x7FFF_FFFF {
            return Err(MvfError::CorruptContainer(
                "PNG chunk length exceeds 2^31-1".to_string(),
            ));
        }

        let chunk_type: [u8; 4] = [
            input[offset + 4],
            input[offset + 5],
            input[offset + 6],
            input[offset + 7],
        ];

        let data_start = header_end;
        let data_end = data_start
            .checked_add(length)
            .ok_or_else(|| MvfError::CorruptContainer("PNG chunk payload overflow".to_string()))?;
        let crc_end = data_end
            .checked_add(4)
            .ok_or_else(|| MvfError::CorruptContainer("PNG chunk CRC overflow".to_string()))?;
        if crc_end > input.len() {
            return Err(MvfError::CorruptContainer(
                "truncated PNG chunk payload or CRC".to_string(),
            ));
        }

        let payload = &input[data_start..data_end];
        let expected_crc = u32::from_be_bytes([
            input[data_end],
            input[data_end + 1],
            input[data_end + 2],
            input[data_end + 3],
        ]);

        let mut hasher = Crc32Hasher::new();
        hasher.update(&chunk_type);
        hasher.update(payload);
        if hasher.finalize() != expected_crc {
            return Err(MvfError::InvalidCrc { chunk_type });
        }

        chunk_count = chunk_count.saturating_add(1);
        if chunk_count > limits.max_chunks {
            return Err(MvfError::ChunkLimitExceeded {
                count: chunk_count,
                limit: limits.max_chunks,
            });
        }

        // Bit 5 of byte 0 (lowercase first ASCII letter) designates ancillary PNG chunks.
        if (chunk_type[0] & 0x20) != 0 {
            ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
            if ancillary_chunk_count > limits.max_ancillary_chunks {
                return Err(MvfError::AncillaryChunkLimitExceeded {
                    count: ancillary_chunk_count,
                    limit: limits.max_ancillary_chunks,
                });
            }
        }

        if chunk_count == 1 && &chunk_type != b"IHDR" {
            return Err(MvfError::CorruptContainer(
                "first PNG chunk must be IHDR".to_string(),
            ));
        }

        match &chunk_type {
            b"IHDR" => {
                if saw_ihdr || length != 13 {
                    return Err(MvfError::CorruptContainer(
                        "duplicate or invalid-length IHDR".to_string(),
                    ));
                }
                width = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                height = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                bit_depth = payload[8];
                color_type = payload[9];
                let compression = payload[10];
                let filter = payload[11];
                let interlace = payload[12];

                if compression != 0 || filter != 0 {
                    return Err(MvfError::CorruptContainer(
                        "unsupported PNG compression or filter method".to_string(),
                    ));
                }

                validate_dimensions(width, height, limits)?;
                resources = compute_resource_estimate(
                    width,
                    height,
                    input.len(),
                    limits.max_estimated_peak_bytes,
                )?;
                expected_raw_bytes =
                    compute_expected_png_raw_bytes(width, height, color_type, bit_depth, interlace)?;
                saw_ihdr = true;
            }
            b"IDAT" => {
                idat_chunk_count = idat_chunk_count.saturating_add(1);
                total_idat_bytes = total_idat_bytes.saturating_add(length);

                // Stream-inflate IDAT bytes with a hard ceiling of expected_raw_bytes.
                if !zlib_stream_ended && !inflate_corrupt && !payload.is_empty() {
                    let mut in_off = 0usize;
                    while in_off < payload.len() && !zlib_stream_ended {
                        let res = inflate(
                            &mut inflate_state,
                            &payload[in_off..],
                            &mut inflate_scratch,
                            MZFlush::None,
                        );
                        in_off = in_off.saturating_add(res.bytes_consumed);
                        total_inflated = total_inflated
                            .checked_add(res.bytes_written as u64)
                            .ok_or(MvfError::DecompressionBomb {
                                limit: expected_raw_bytes,
                            })?;
                        if total_inflated > expected_raw_bytes {
                            return Err(MvfError::DecompressionBomb {
                                limit: expected_raw_bytes,
                            });
                        }
                        match res.status {
                            Ok(MZStatus::Ok) => {
                                if res.bytes_consumed == 0 && res.bytes_written == 0 {
                                    break;
                                }
                            }
                            Ok(MZStatus::StreamEnd) => {
                                zlib_stream_ended = true;
                                break;
                            }
                            Ok(MZStatus::NeedDict) | Err(_) => {
                                inflate_corrupt = true;
                                break;
                            }
                        }
                    }
                }
            }
            b"PLTE" => {
                has_plte = true;
            }
            b"tRNS" => {
                has_trns = true;
                if raw_trns.is_none() && length <= 256 {
                    raw_trns = Some(payload.to_vec());
                }
            }
            b"acTL" | b"fcTL" | b"fdAT" => {
                is_apng = true;
            }
            b"cICP" => {
                color_counts.cicp = color_counts.cicp.saturating_add(1);
                if length != 4 {
                    return Err(MvfError::CorruptContainer(
                        "cICP chunk must be exactly 4 bytes".to_string(),
                    ));
                }
                if cicp.is_none() {
                    cicp = Some(CicpInfo {
                        colour_primaries: payload[0],
                        transfer_characteristics: payload[1],
                        matrix_coefficients: payload[2],
                        video_full_range_flag: payload[3],
                    });
                }
            }
            b"iCCP" => {
                color_counts.iccp = color_counts.iccp.saturating_add(1);
                let nul_pos = payload
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or_else(|| {
                        MvfError::CorruptContainer("iCCP missing NUL separator".to_string())
                    })?;
                if nul_pos == 0 || nul_pos > 79 || nul_pos + 2 > payload.len() {
                    return Err(MvfError::CorruptContainer(
                        "invalid iCCP header".to_string(),
                    ));
                }
                let comp_method = payload[nul_pos + 1];
                if comp_method != 0 {
                    return Err(MvfError::CorruptContainer(
                        "unsupported iCCP compression method".to_string(),
                    ));
                }
                let compressed = &payload[nul_pos + 2..];
                if compressed.len() > limits.max_iccp_compressed {
                    return Err(MvfError::IccpTooLarge {
                        size: compressed.len(),
                        limit: limits.max_iccp_compressed,
                    });
                }
                let decompressed =
                    decompress_to_vec_zlib_with_limit(compressed, limits.max_iccp_decompressed)
                        .map_err(|e| {
                            if e.status == TINFLStatus::HasMoreOutput {
                                MvfError::IccpTooLarge {
                                    size: limits.max_iccp_decompressed.saturating_add(1),
                                    limit: limits.max_iccp_decompressed,
                                }
                            } else {
                                MvfError::CorruptContainer(format!(
                                    "corrupt iCCP zlib stream: {:?}",
                                    e.status
                                ))
                            }
                        })?;
                if icc_profile.is_none() {
                    icc_profile = Some(decompressed);
                }
            }
            b"sRGB" => {
                color_counts.srgb = color_counts.srgb.saturating_add(1);
                has_srgb_chunk = true;
                if length == 1 && srgb_rendering_intent.is_none() {
                    srgb_rendering_intent = Some(payload[0]);
                }
            }
            b"gAMA" => {
                color_counts.gama = color_counts.gama.saturating_add(1);
                if length == 4 && gama.is_none() {
                    gama = Some(u32::from_be_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ]));
                }
            }
            b"cHRM" => {
                color_counts.chrm = color_counts.chrm.saturating_add(1);
                if length == 32 && chrm.is_none() {
                    let read4 = |idx: usize| -> u32 {
                        u32::from_be_bytes([
                            payload[idx],
                            payload[idx + 1],
                            payload[idx + 2],
                            payload[idx + 3],
                        ])
                    };
                    chrm = Some(ChrmInfo {
                        white_x: read4(0),
                        white_y: read4(4),
                        red_x: read4(8),
                        red_y: read4(12),
                        green_x: read4(16),
                        green_y: read4(20),
                        blue_x: read4(24),
                        blue_y: read4(28),
                    });
                }
            }
            b"eXIf" => {
                // PNG eXIf starts directly at byte 0 with II/MM TIFF header (NO Exif\0\0 prefix).
                let summary = exif::parse_tiff_summary(payload)?;
                if !has_exif {
                    exif_orientation = summary.orientation;
                    has_exif = true;
                }
                has_gps |= summary.has_gps_ifd;
                has_embedded_thumbnail |= summary.has_embedded_thumbnail;
            }
            b"pHYs" => {
                if length == 9 {
                    let ppu_x =
                        u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let ppu_y =
                        u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                    let unit = payload[8];
                    if unit == 1
                        && ppu_x > 0
                        && ppu_y > 0
                        && ppu_x <= MAX_REASONABLE_PPU
                        && ppu_y <= MAX_REASONABLE_PPU
                    {
                        valid_phys = Some(PhysInfo { ppu_x, ppu_y, unit });
                    }
                }
            }
            b"tEXt" => {
                text_summary.text_chunks = text_summary.text_chunks.saturating_add(1);
                text_summary.text_bytes = text_summary.text_bytes.saturating_add(length);
            }
            b"zTXt" => {
                // Record compressed size WITHOUT inflating.
                text_summary.ztxt_chunks = text_summary.ztxt_chunks.saturating_add(1);
                text_summary.ztxt_bytes = text_summary.ztxt_bytes.saturating_add(length);
            }
            b"iTXt" => {
                // Record compressed/raw size and check uncompressed keyword prefix WITHOUT inflating.
                text_summary.itxt_chunks = text_summary.itxt_chunks.saturating_add(1);
                text_summary.itxt_bytes = text_summary.itxt_bytes.saturating_add(length);
                if let Some(nul_pos) = payload.iter().position(|&b| b == 0) {
                    if &payload[..nul_pos] == b"XML:com.adobe.xmp" {
                        has_xmp_or_iptc = true;
                    }
                }
            }
            b"IEND" => {
                if length != 0 {
                    return Err(MvfError::CorruptContainer(
                        "IEND chunk must have length 0".to_string(),
                    ));
                }
                saw_iend = true;
                iend_end_offset = crc_end;
                break;
            }
            _ => {}
        }

        offset = crc_end;
    }

    if !saw_ihdr || !saw_iend || idat_chunk_count == 0 {
        return Err(MvfError::CorruptContainer(
            "PNG missing required IHDR, IDAT, or IEND chunk".to_string(),
        ));
    }

    // Anti-Slowloris IDAT chunk flood check (blocks 1-byte IDAT chunk floods while permitting
    // valid sparse PNGs with <= 16 IDAT chunks).
    if idat_chunk_count > limits.max_idat_chunks_unbounded {
        let avg = total_idat_bytes / idat_chunk_count;
        if avg < limits.min_avg_idat_bytes {
            return Err(MvfError::IdatFlood {
                chunks: idat_chunk_count,
                avg_bytes: avg,
            });
        }
    }

    // Drain any buffered zlib output and verify strict cap against expected_raw_bytes.
    if inflate_corrupt {
        return Err(MvfError::CorruptContainer(
            "corrupt zlib stream in PNG IDAT".to_string(),
        ));
    }
    if !zlib_stream_ended {
        loop {
            let res = inflate(
                &mut inflate_state,
                &[],
                &mut inflate_scratch,
                MZFlush::Finish,
            );
            total_inflated = total_inflated
                .checked_add(res.bytes_written as u64)
                .ok_or(MvfError::DecompressionBomb {
                    limit: expected_raw_bytes,
                })?;
            if total_inflated > expected_raw_bytes {
                return Err(MvfError::DecompressionBomb {
                    limit: expected_raw_bytes,
                });
            }
            match res.status {
                Ok(MZStatus::StreamEnd) => {
                    zlib_stream_ended = true;
                    break;
                }
                Ok(MZStatus::Ok) => {
                    if res.bytes_written == 0 {
                        break;
                    }
                }
                Ok(MZStatus::NeedDict) | Err(_) => {
                    return Err(MvfError::CorruptContainer(
                        "corrupt or truncated zlib stream in PNG IDAT".to_string(),
                    ));
                }
            }
        }
    }
    if !zlib_stream_ended || total_inflated < expected_raw_bytes {
        return Err(MvfError::CorruptContainer(
            "truncated PNG IDAT decompressed scanline data".to_string(),
        ));
    }

    let trailing_bytes = input.len().saturating_sub(iend_end_offset);
    let icc_profile_bytes = icc_profile.as_ref().map_or(0, Vec::len);
    let has_iccp = icc_profile.is_some();

    let metadata = MetadataCategories {
        exif: has_exif,
        gps: has_gps,
        icc_profile: has_iccp,
        text_chunks: text_summary.has_any(),
        xmp_or_iptc: has_xmp_or_iptc,
        embedded_thumbnail: has_embedded_thumbnail,
        apng: is_apng,
        mpf: false,
        trailing_bytes: trailing_bytes > 0,
    };

    let structural = StructuralReport {
        format: ImageFormat::Png,
        width,
        height,
        raw_width: width,
        raw_height: height,
        file_bytes: input.len(),
        clean_container_bytes: iend_end_offset,
        trailing_bytes,
        bit_depth: Some(bit_depth),
        color_type: Some(color_type),
        chunk_count,
        ancillary_chunk_count,
        idat_chunk_count,
        total_idat_bytes,
        jpeg_sos_count: 0,
        exif_orientation,
        has_apng: is_apng,
        has_mpf: false,
        has_plte,
        has_plte_trns: color_type == 3 && has_plte && has_trns,
        has_trns,
        cicp,
        icc_cicp: None,
        has_iccp,
        icc_profile_bytes,
        has_srgb: has_srgb_chunk,
        srgb_rendering_intent,
        gama,
        chrm,
        has_non_srgb_icc: false,
        has_hdr_cicp: false,
        color_authority: ColorAuthority::UntaggedSrgb,
        color_conflicts: Vec::new(),
        phys: valid_phys,
        text_summary,
        metadata,
        resources,
    };

    Ok(Stage0Result {
        structural,
        icc_profile,
        raw_trns,
        is_adobe_ycck: false,
        color_counts,
    })
}

fn scan_jpeg(input: &[u8], limits: &LimitsConfig) -> Result<Stage0Result, MvfError> {
    let mut pos: usize = 2; // Skip leading FF D8 SOI
    let mut marker_count: usize = 1; // Count SOI
    let mut ancillary_chunk_count: usize = 0;

    let mut saw_sof = false;
    let mut saw_eoi = false;
    let mut eoi_end_offset: usize = 0;

    let mut width: u32 = 0;
    let mut height: u32 = 0;
    let mut sof_precision: Option<u8> = None;
    let mut pixels: u64 = 0;
    let mut sof_components: u8 = 0;
    let mut sos_count: usize = 0;
    let mut resources = ResourceEstimate {
        pixel_count: 0,
        decoded_rgb_bytes: 0,
        decoded_rgba_bytes: 0,
        estimated_peak_bytes: 0,
    };

    let mut has_exif = false;
    let mut has_gps = false;
    let mut has_embedded_thumbnail = false;
    let mut has_xmp_or_iptc = false;
    let mut has_jpeg_com = false;
    let mut exif_orientation: u8 = 1;
    let mut has_jpeg_mpf = false;
    let mut adobe_transform: Option<u8> = None;

    // Collect ICC_PROFILE APP2 slices as (seq_no, total_chunks, slice) within max_iccp_decompressed.
    let mut icc_chunks: Vec<(u8, u8, &[u8])> = Vec::new();
    let mut icc_accum_bytes: usize = 0;

    while pos < input.len() {
        if input[pos] != 0xFF {
            return Err(MvfError::CorruptContainer(
                "expected 0xFF JPEG marker prefix".to_string(),
            ));
        }
        // Skip optional fill 0xFF bytes per ITU-T T.81 B.1.1.2.
        while pos < input.len() && input[pos] == 0xFF {
            pos += 1;
        }
        if pos >= input.len() {
            return Err(MvfError::CorruptContainer(
                "truncated JPEG marker".to_string(),
            ));
        }

        let marker = input[pos];
        pos += 1;

        marker_count = marker_count.saturating_add(1);
        if marker_count > limits.max_chunks {
            return Err(MvfError::ChunkLimitExceeded {
                count: marker_count,
                limit: limits.max_chunks,
            });
        }

        match marker {
            0x00 => {
                return Err(MvfError::CorruptContainer(
                    "unexpected stuffed 0xFF00 outside entropy data".to_string(),
                ));
            }
            0xD8 => {
                return Err(MvfError::CorruptContainer(
                    "unexpected nested JPEG SOI marker".to_string(),
                ));
            }
            0xD9 => {
                saw_eoi = true;
                eoi_end_offset = pos;
                break;
            }
            0x01 | 0xD0..=0xD7 => {
                // Standalone TEM / RST0..RST7 markers have no length field.
                continue;
            }
            _ => {}
        }

        // All remaining JPEG markers carry a 2-byte big-endian segment length (>= 2).
        let len_end = pos
            .checked_add(2)
            .ok_or_else(|| MvfError::CorruptContainer("JPEG marker length overflow".to_string()))?;
        if len_end > input.len() {
            return Err(MvfError::CorruptContainer(
                "truncated JPEG segment length".to_string(),
            ));
        }
        let seg_len = u16::from_be_bytes([input[pos], input[pos + 1]]) as usize;
        if seg_len < 2 {
            return Err(MvfError::CorruptContainer(
                "JPEG segment length < 2".to_string(),
            ));
        }
        let seg_end = pos
            .checked_add(seg_len)
            .ok_or_else(|| MvfError::CorruptContainer("JPEG segment end overflow".to_string()))?;
        if seg_end > input.len() {
            return Err(MvfError::CorruptContainer(
                "truncated JPEG segment payload".to_string(),
            ));
        }

        let payload = &input[pos + 2..seg_end];
        // Strictly step past the entire length-prefixed segment (NEVER byte-scan APP1/EXIF for FF D9).
        pos = seg_end;

        match marker {
            // Supported DCT SOF markers: Baseline (C0), Extended Sequential (C1), Progressive (C2).
            0xC0 | 0xC1 | 0xC2 => {
                if payload.len() < 6 {
                    return Err(MvfError::CorruptContainer(
                        "truncated JPEG SOF segment".to_string(),
                    ));
                }
                sof_precision = Some(payload[0]);
                height = u16::from_be_bytes([payload[1], payload[2]]) as u32;
                width = u16::from_be_bytes([payload[3], payload[4]]) as u32;
                sof_components = payload[5];
                pixels = validate_dimensions(width, height, limits)?;
                resources = compute_resource_estimate(
                    width,
                    height,
                    input.len(),
                    limits.max_estimated_peak_bytes,
                )?;
                saw_sof = true;
            }
            // Fail closed on lossless, differential, and arithmetic-coded SOF markers.
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Err(MvfError::UnsupportedSof(marker));
            }
            // Start of Scan (SOS): validate progressive scan budgets, then scan entropy data only.
            0xDA => {
                if !saw_sof {
                    return Err(MvfError::CorruptContainer(
                        "JPEG SOS encountered before SOF".to_string(),
                    ));
                }
                sos_count = sos_count.saturating_add(1);
                let pixel_scans = pixels.saturating_mul(sos_count as u64);
                if sos_count > limits.max_progressive_scans
                    || pixel_scans > limits.max_progressive_pixel_scans
                {
                    return Err(MvfError::ProgressiveScanLimitExceeded {
                        scans: sos_count,
                        pixel_scans,
                    });
                }

                // Byte-scan entropy-coded scan segment, honoring FF 00 stuffing and FF D0..D7 RST.
                while pos < input.len() {
                    if input[pos] != 0xFF {
                        pos += 1;
                        continue;
                    }
                    let ff_start = pos;
                    while pos < input.len() && input[pos] == 0xFF {
                        pos += 1;
                    }
                    if pos >= input.len() {
                        return Err(MvfError::CorruptContainer(
                            "truncated JPEG entropy-coded data".to_string(),
                        ));
                    }
                    let code = input[pos];
                    if code == 0x00 || (0xD0..=0xD7).contains(&code) {
                        pos += 1;
                        continue;
                    }
                    // Found the next real marker terminating the entropy stream; rewind to 0xFF.
                    pos = ff_start;
                    break;
                }
            }
            // APP0: JFIF\0 header with optional embedded thumbnail dimensions (bytes 12 and 13).
            0xE0 => {
                ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
                if ancillary_chunk_count > limits.max_ancillary_chunks {
                    return Err(MvfError::AncillaryChunkLimitExceeded {
                        count: ancillary_chunk_count,
                        limit: limits.max_ancillary_chunks,
                    });
                }
                if payload.len() >= 14
                    && payload.starts_with(b"JFIF\0")
                    && payload[12] > 0
                    && payload[13] > 0
                {
                    has_embedded_thumbnail = true;
                }
            }
            // APP1: EXIF (Exif\0\0 + TIFF) or XMP (http://ns.adobe.com/xap/1.0/\0).
            0xE1 => {
                ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
                if ancillary_chunk_count > limits.max_ancillary_chunks {
                    return Err(MvfError::AncillaryChunkLimitExceeded {
                        count: ancillary_chunk_count,
                        limit: limits.max_ancillary_chunks,
                    });
                }
                if let Some(summary) = exif::parse_jpeg_app1_summary(payload)? {
                    if !has_exif {
                        exif_orientation = summary.orientation;
                        has_exif = true;
                    }
                    has_gps |= summary.has_gps_ifd;
                    has_embedded_thumbnail |= summary.has_embedded_thumbnail;
                } else if payload.starts_with(b"http://ns.adobe.com/xap/1.0/\0") {
                    has_xmp_or_iptc = true;
                }
            }
            // APP2: MPF\0 multi-picture or ICC_PROFILE\0 segments.
            0xE2 => {
                ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
                if ancillary_chunk_count > limits.max_ancillary_chunks {
                    return Err(MvfError::AncillaryChunkLimitExceeded {
                        count: ancillary_chunk_count,
                        limit: limits.max_ancillary_chunks,
                    });
                }
                if payload.starts_with(b"MPF\0") {
                    has_jpeg_mpf = true;
                } else if payload.starts_with(b"ICC_PROFILE\0") && payload.len() >= 14 {
                    let seq_no = payload[12];
                    let total_chunks = payload[13];
                    let chunk_data = &payload[14..];
                    if seq_no >= 1 && total_chunks >= 1 && seq_no <= total_chunks {
                        icc_accum_bytes = icc_accum_bytes.saturating_add(chunk_data.len());
                        if icc_accum_bytes > limits.max_iccp_decompressed {
                            return Err(MvfError::IccpTooLarge {
                                size: icc_accum_bytes,
                                limit: limits.max_iccp_decompressed,
                            });
                        }
                        icc_chunks.push((seq_no, total_chunks, chunk_data));
                    }
                }
            }
            // APP13: Photoshop 3.0\0 (IPTC / IRB metadata).
            0xED => {
                ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
                if ancillary_chunk_count > limits.max_ancillary_chunks {
                    return Err(MvfError::AncillaryChunkLimitExceeded {
                        count: ancillary_chunk_count,
                        limit: limits.max_ancillary_chunks,
                    });
                }
                if payload.starts_with(b"Photoshop 3.0\0") {
                    has_xmp_or_iptc = true;
                }
            }
            // APP14 Adobe marker (color transform flag at byte 11: 0=RGB/CMYK, 1=YCbCr, 2=YCCK).
            0xEE => {
                ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
                if ancillary_chunk_count > limits.max_ancillary_chunks {
                    return Err(MvfError::AncillaryChunkLimitExceeded {
                        count: ancillary_chunk_count,
                        limit: limits.max_ancillary_chunks,
                    });
                }
                if payload.len() >= 12 && payload.starts_with(b"Adobe") {
                    adobe_transform = Some(payload[11]);
                }
            }
            // COM (JPEG comment segment).
            0xFE => {
                ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
                if ancillary_chunk_count > limits.max_ancillary_chunks {
                    return Err(MvfError::AncillaryChunkLimitExceeded {
                        count: ancillary_chunk_count,
                        limit: limits.max_ancillary_chunks,
                    });
                }
                has_jpeg_com = true;
            }
            // Other APPn segments.
            0xE3..=0xEC | 0xEF => {
                ancillary_chunk_count = ancillary_chunk_count.saturating_add(1);
                if ancillary_chunk_count > limits.max_ancillary_chunks {
                    return Err(MvfError::AncillaryChunkLimitExceeded {
                        count: ancillary_chunk_count,
                        limit: limits.max_ancillary_chunks,
                    });
                }
            }
            _ => {}
        }
    }

    if !saw_sof || sos_count == 0 || !saw_eoi {
        return Err(MvfError::CorruptContainer(
            "JPEG missing required SOF, SOS, or EOI marker".to_string(),
        ));
    }

    let icc_profile = reassemble_jpeg_icc(&mut icc_chunks, limits.max_iccp_decompressed)?;
    let icc_profile_bytes = icc_profile.as_ref().map_or(0, Vec::len);
    let has_iccp = icc_profile.is_some();
    let trailing_bytes = input.len().saturating_sub(eoi_end_offset);
    let is_adobe_ycck = sof_components == 4 && adobe_transform == Some(2);

    let mut color_counts = ColorChunkCounts::default();
    if has_iccp {
        color_counts.iccp = 1;
    }

    let metadata = MetadataCategories {
        exif: has_exif,
        gps: has_gps,
        icc_profile: has_iccp,
        text_chunks: has_jpeg_com,
        xmp_or_iptc: has_xmp_or_iptc,
        embedded_thumbnail: has_embedded_thumbnail,
        apng: false,
        mpf: has_jpeg_mpf,
        trailing_bytes: trailing_bytes > 0,
    };

    let structural = StructuralReport {
        format: ImageFormat::Jpeg,
        width,
        height,
        raw_width: width,
        raw_height: height,
        file_bytes: input.len(),
        clean_container_bytes: eoi_end_offset,
        trailing_bytes,
        bit_depth: sof_precision,
        color_type: None,
        chunk_count: marker_count,
        ancillary_chunk_count,
        idat_chunk_count: 0,
        total_idat_bytes: 0,
        jpeg_sos_count: sos_count,
        exif_orientation,
        has_apng: false,
        has_mpf: has_jpeg_mpf,
        has_plte: false,
        has_plte_trns: false,
        has_trns: false,
        cicp: None,
        icc_cicp: None,
        has_iccp,
        icc_profile_bytes,
        has_srgb: false,
        srgb_rendering_intent: None,
        gama: None,
        chrm: None,
        has_non_srgb_icc: false,
        has_hdr_cicp: false,
        color_authority: ColorAuthority::UntaggedSrgb,
        color_conflicts: Vec::new(),
        phys: None,
        text_summary: TextChunkSummary::default(),
        metadata,
        resources,
    };

    Ok(Stage0Result {
        structural,
        icc_profile,
        raw_trns: None,
        is_adobe_ycck,
        color_counts,
    })
}

fn reassemble_jpeg_icc(
    chunks: &mut [(u8, u8, &[u8])],
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, MvfError> {
    if chunks.is_empty() {
        return Ok(None);
    }
    chunks.sort_by_key(|c| c.0);
    let expected_total = chunks[0].1;
    let mut assembled = Vec::new();
    let mut expected_seq: u8 = 1;

    for &(seq, total, data) in chunks.iter() {
        if total != expected_total {
            return Ok(None);
        }
        if seq == expected_seq {
            if assembled.len().saturating_add(data.len()) > max_bytes {
                return Err(MvfError::IccpTooLarge {
                    size: assembled.len().saturating_add(data.len()),
                    limit: max_bytes,
                });
            }
            assembled.extend_from_slice(data);
            expected_seq = expected_seq.saturating_add(1);
        } else if seq < expected_seq {
            // Ignore duplicate sequence chunk
            continue;
        } else {
            // Missing intermediate sequence chunk; ignore incomplete profile
            return Ok(None);
        }
    }

    if expected_seq.saturating_sub(1) == expected_total && !assembled.is_empty() {
        Ok(Some(assembled))
    } else {
        Ok(None)
    }
}
