use moxcms::{ColorProfile, Layout, TransformOptions};

use crate::stage0::Stage0Result;
use crate::types::{
    ChrmInfo, CicpInfo, ColorAuthority, ColorConflict, MvfError, StructuralReport,
};

/// Canonical sRGB `gAMA` integer (1 / 2.2 * 100_000 = 45455) with +/-10 tolerance.
const CANONICAL_SRGB_GAMA: u32 = 45_455;
const GAMA_TOLERANCE: u32 = 10;

/// Canonical sRGB `cHRM` tuple with +/-10 tolerance per coordinate.
const CANONICAL_SRGB_CHRM: [u32; 8] = [
    31_270, 32_900, 64_000, 33_000, 30_000, 60_000, 15_000, 6_000,
];
const CHRM_TOLERANCE: u32 = 10;

/// Maximum ICC tag table entries scanned when searching for an embedded `cicp` tag.
const MAX_ICC_TAGS: usize = 512;

/// Parses the 4-byte data color space signature (bytes 16..20) from a valid ICC header.
pub fn icc_color_space(icc: &[u8]) -> Option<[u8; 4]> {
    if icc.len() < 128 || &icc[36..40] != b"acsp" {
        return None;
    }
    Some([icc[16], icc[17], icc[18], icc[19]])
}

/// Scans an ICC v4 profile byte slice for an embedded `cicp` tag (`b"cicp"`) using checked arithmetic.
pub fn extract_icc_cicp(icc: &[u8]) -> Option<CicpInfo> {
    if icc.len() < 132 || &icc[36..40] != b"acsp" {
        return None;
    }
    let tag_count = u32::from_be_bytes([icc[128], icc[129], icc[130], icc[131]]) as usize;
    let bounded_count = tag_count.min(MAX_ICC_TAGS);

    for i in 0..bounded_count {
        let entry_off = 132usize.checked_add(i.checked_mul(12)?)?;
        let entry_end = entry_off.checked_add(12)?;
        if entry_end > icc.len() {
            break;
        }
        if &icc[entry_off..entry_off + 4] == b"cicp" {
            let tag_offset = u32::from_be_bytes([
                icc[entry_off + 4],
                icc[entry_off + 5],
                icc[entry_off + 6],
                icc[entry_off + 7],
            ]) as usize;
            let tag_size = u32::from_be_bytes([
                icc[entry_off + 8],
                icc[entry_off + 9],
                icc[entry_off + 10],
                icc[entry_off + 11],
            ]) as usize;
            if tag_size < 12 {
                return None;
            }
            let tag_end = tag_offset.checked_add(12)?;
            if tag_end > icc.len() {
                return None;
            }
            if &icc[tag_offset..tag_offset + 4] == b"cicp" {
                return Some(CicpInfo {
                    colour_primaries: icc[tag_offset + 8],
                    transfer_characteristics: icc[tag_offset + 9],
                    matrix_coefficients: icc[tag_offset + 10],
                    video_full_range_flag: icc[tag_offset + 11],
                });
            }
        }
    }
    None
}

#[inline]
pub fn is_canonical_srgb_gama(gama: u32) -> bool {
    gama.abs_diff(CANONICAL_SRGB_GAMA) <= GAMA_TOLERANCE
}

#[inline]
pub fn is_canonical_srgb_chrm(chrm: ChrmInfo) -> bool {
    let vals = [
        chrm.white_x,
        chrm.white_y,
        chrm.red_x,
        chrm.red_y,
        chrm.green_x,
        chrm.green_y,
        chrm.blue_x,
        chrm.blue_y,
    ];
    vals.iter()
        .zip(CANONICAL_SRGB_CHRM.iter())
        .all(|(&a, &b)| a.abs_diff(b) <= CHRM_TOLERANCE)
}

/// Deterministic 27-point RGB cube probe to classify whether a valid ICC profile differs from sRGB.
fn probe_icc_is_non_srgb(icc: &[u8], icc_cicp: Option<CicpInfo>) -> bool {
    if let Some(c) = icc_cicp {
        if !c.is_srgb() {
            return true;
        }
    }
    match icc_color_space(icc) {
        Some(cs) if &cs == b"RGB " => {}
        Some(_) => return true, // Grayscale or CMYK ICC profile is non-sRGB.
        None => return false,
    }

    let src = match ColorProfile::new_from_slice(icc) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let dst = ColorProfile::new_srgb();
    let transform = match src.create_transform_8bit(
        Layout::Rgb,
        &dst,
        Layout::Rgb,
        TransformOptions::default(),
    ) {
        Ok(t) => t,
        Err(_) => return false,
    };

    const LEVELS: [u8; 3] = [0, 128, 255];
    let mut probe_in = [0u8; 27 * 3];
    let mut idx = 0usize;
    for &r in &LEVELS {
        for &g in &LEVELS {
            for &b in &LEVELS {
                probe_in[idx] = r;
                probe_in[idx + 1] = g;
                probe_in[idx + 2] = b;
                idx += 3;
            }
        }
    }

    let mut probe_out = [0u8; 27 * 3];
    if transform.transform(&probe_in, &mut probe_out).is_err() {
        return false;
    }

    probe_in
        .iter()
        .zip(probe_out.iter())
        .any(|(&a, &b)| a.abs_diff(b) > 1)
}

/// Populates PNG Third Edition color authority, HDR flags, embedded ICC cICP, and strictly factual
/// color conflicts in `stage0.structural`.
pub fn populate_color_forensics(stage0: &mut Stage0Result) {
    let icc_cicp = stage0.icc_profile.as_deref().and_then(extract_icc_cicp);
    let icc_is_non_srgb = stage0
        .icc_profile
        .as_deref()
        .map_or(false, |icc| probe_icc_is_non_srgb(icc, icc_cicp));

    let s = &mut stage0.structural;
    s.icc_cicp = icc_cicp;
    s.has_non_srgb_icc = icc_is_non_srgb;
    s.has_hdr_cicp = s.cicp.map_or(false, CicpInfo::is_hdr_transfer)
        || icc_cicp.map_or(false, CicpInfo::is_hdr_transfer);

    // W3C PNG Third Edition precedence: cICP -> iCCP -> sRGB -> gAMA + cHRM -> untagged sRGB.
    s.color_authority = if s.cicp.is_some() {
        ColorAuthority::Cicp
    } else if s.has_iccp {
        ColorAuthority::Iccp
    } else if s.has_srgb {
        ColorAuthority::Srgb
    } else if s.gama.is_some() || s.chrm.is_some() {
        ColorAuthority::GamaChrm
    } else {
        ColorAuthority::UntaggedSrgb
    };

    // Factual spec-level color chunk conflict reporting (zero false alarms on benign fallbacks).
    let mut conflicts = Vec::new();

    if stage0.color_counts.cicp > 1 {
        conflicts.push(ColorConflict::DuplicateColorChunk {
            chunk_type: *b"cICP",
            count: stage0.color_counts.cicp,
        });
    }
    if stage0.color_counts.iccp > 1 {
        conflicts.push(ColorConflict::DuplicateColorChunk {
            chunk_type: *b"iCCP",
            count: stage0.color_counts.iccp,
        });
    }
    if stage0.color_counts.srgb > 1 {
        conflicts.push(ColorConflict::DuplicateColorChunk {
            chunk_type: *b"sRGB",
            count: stage0.color_counts.srgb,
        });
    }
    if stage0.color_counts.gama > 1 {
        conflicts.push(ColorConflict::DuplicateColorChunk {
            chunk_type: *b"gAMA",
            count: stage0.color_counts.gama,
        });
    }
    if stage0.color_counts.chrm > 1 {
        conflicts.push(ColorConflict::DuplicateColorChunk {
            chunk_type: *b"cHRM",
            count: stage0.color_counts.chrm,
        });
    }

    // Rule 1: iCCP coexisting with sRGB is explicitly forbidden by the PNG specification.
    if s.has_iccp && s.has_srgb {
        conflicts.push(ColorConflict::IccpWithSrgb);
    }

    // Rule 2: sRGB coexisting with non-canonical gAMA (outside 45455 +/- 10) or non-sRGB cHRM.
    // Benign spec fallback (sRGB + gAMA 45455 +/- 10 + sRGB cHRM +/- 10) is NEVER flagged.
    if s.has_srgb {
        if let Some(g) = s.gama {
            if !is_canonical_srgb_gama(g) {
                conflicts.push(ColorConflict::SrgbWithNonCanonicalGama { gama: g });
            }
        }
        if let Some(c) = s.chrm {
            if !is_canonical_srgb_chrm(c) {
                conflicts.push(ColorConflict::SrgbWithNonCanonicalChrm);
            }
        }
    }

    // Rule 3: cICP coexisting with disagreeing sRGB or iCCP.
    if let Some(c) = s.cicp {
        if s.has_srgb && !c.is_srgb() {
            conflicts.push(ColorConflict::CicpDisagreesWithSrgb);
        }
        if s.has_iccp {
            let disagrees = match icc_cicp {
                Some(ic) => ic != c,
                None => (!c.is_srgb() && !icc_is_non_srgb) || (c.is_srgb() && icc_is_non_srgb),
            };
            if disagrees {
                conflicts.push(ColorConflict::CicpDisagreesWithIccp);
            }
        }
    }

    // Note: iCCP + legacy gAMA (without sRGB) is recorded factually without TRC heuristics
    // and is NOT flagged as a conflict; iCCP takes authority when baking to 8-bit sRGB.
    s.color_conflicts = conflicts;
}

/// Fail-closed HDR and unsupported cICP gate enforced by cleaners (`design_clean`, `ai_safe_export`,
/// `clean_raw_pixels`). `preflight()` and `inspect()` intentionally skip this gate so HDR images
/// can still be inspected.
pub fn validate_cleanable_color(structural: &StructuralReport) -> Result<(), MvfError> {
    if let Some(cicp) = structural.cicp {
        if cicp.is_hdr_transfer() {
            return Err(MvfError::UnsupportedHdrTransfer {
                transfer: cicp.transfer_characteristics,
            });
        }
        if !cicp.is_srgb() {
            return Err(MvfError::UnsupportedCicp { cicp });
        }
    }

    if let Some(icc_cicp) = structural.icc_cicp {
        if icc_cicp.is_hdr_transfer() {
            return Err(MvfError::UnsupportedHdrTransfer {
                transfer: icc_cicp.transfer_characteristics,
            });
        }
    }

    Ok(())
}

/// Bakes RGB channels of a straight 8-bit RGBA buffer into canonical 8-bit sRGB while leaving the
/// alpha channel strictly untouched.
///
/// Returns `Ok(true)` when a color conversion transform was applied, or `Ok(false)` when the
/// Zero-Drift Identity Path bypassed `moxcms` cleanly.
pub fn bake_to_srgb_in_place(
    rgba: &mut [u8],
    stage0: &Stage0Result,
    input_was_cmyk: bool,
) -> Result<bool, MvfError> {
    validate_cleanable_color(&stage0.structural)?;

    match stage0.structural.color_authority {
        ColorAuthority::UntaggedSrgb | ColorAuthority::Srgb | ColorAuthority::Cicp => {
            // Strict byte-copy identity: zero float/LUT drift, moxcms completely bypassed.
            Ok(false)
        }
        ColorAuthority::GamaChrm => {
            let gama_is_srgb = stage0
                .structural
                .gama
                .map_or(true, is_canonical_srgb_gama);
            let chrm_is_srgb = stage0
                .structural
                .chrm
                .map_or(true, is_canonical_srgb_chrm);
            if gama_is_srgb && chrm_is_srgb {
                return Ok(false);
            }
            if let Some(gama) = stage0.structural.gama {
                if gama > 0 && !is_canonical_srgb_gama(gama) {
                    apply_gama_to_srgb_lut(rgba, gama);
                    return Ok(true);
                }
            }
            Ok(false)
        }
        ColorAuthority::Iccp => {
            let icc = match stage0.icc_profile.as_deref() {
                Some(bytes) => bytes,
                None => return Ok(false),
            };
            let cs = icc_color_space(icc).ok_or_else(|| {
                MvfError::ColorProfileError("invalid ICC profile header".to_string())
            })?;

            // zune-jpeg already decoded CMYK JPEGs into 3-channel RGB; do not apply a 4-channel CMYK ICC.
            if &cs == b"CMYK" && input_was_cmyk {
                return Ok(false);
            }

            let src_profile = ColorProfile::new_from_slice(icc)
                .map_err(|e| MvfError::ColorProfileError(format!("{:?}", e)))?;
            let dst_profile = ColorProfile::new_srgb();
            let pixel_count = rgba.len() / 4;

            if &cs == b"RGB " {
                let transform = src_profile
                    .create_transform_8bit(
                        Layout::Rgb,
                        &dst_profile,
                        Layout::Rgb,
                        TransformOptions::default(),
                    )
                    .map_err(|e| MvfError::ColorProfileError(format!("{:?}", e)))?;

                let mut src_rgb = vec![0u8; pixel_count * 3];
                let mut dst_rgb = vec![0u8; pixel_count * 3];
                for (px, rgb_out) in rgba.chunks_exact(4).zip(src_rgb.chunks_exact_mut(3)) {
                    rgb_out[0] = px[0];
                    rgb_out[1] = px[1];
                    rgb_out[2] = px[2];
                }
                transform
                    .transform(&src_rgb, &mut dst_rgb)
                    .map_err(|e| MvfError::ColorProfileError(format!("{:?}", e)))?;

                // Copy baked sRGB back into RGBA while leaving alpha strictly untouched.
                for (px, rgb_in) in rgba.chunks_exact_mut(4).zip(dst_rgb.chunks_exact(3)) {
                    px[0] = rgb_in[0];
                    px[1] = rgb_in[1];
                    px[2] = rgb_in[2];
                }
                Ok(true)
            } else if &cs == b"GRAY" {
                let transform = src_profile
                    .create_transform_8bit(
                        Layout::Gray,
                        &dst_profile,
                        Layout::Rgb,
                        TransformOptions::default(),
                    )
                    .map_err(|e| MvfError::ColorProfileError(format!("{:?}", e)))?;

                let mut src_gray = vec![0u8; pixel_count];
                let mut dst_rgb = vec![0u8; pixel_count * 3];
                for (px, g_out) in rgba.chunks_exact(4).zip(src_gray.iter_mut()) {
                    *g_out = px[0];
                }
                transform
                    .transform(&src_gray, &mut dst_rgb)
                    .map_err(|e| MvfError::ColorProfileError(format!("{:?}", e)))?;

                for (px, rgb_in) in rgba.chunks_exact_mut(4).zip(dst_rgb.chunks_exact(3)) {
                    px[0] = rgb_in[0];
                    px[1] = rgb_in[1];
                    px[2] = rgb_in[2];
                }
                Ok(true)
            } else {
                Err(MvfError::ColorProfileError(format!(
                    "unsupported ICC data color space '{}'",
                    String::from_utf8_lossy(&cs)
                )))
            }
        }
    }
}

/// Applies deterministic PNG `gAMA` -> sRGB transfer baking on RGB channels (alpha untouched).
fn apply_gama_to_srgb_lut(rgba: &mut [u8], gama: u32) {
    let file_gamma = (gama as f64) / 100_000.0;
    if !(0.05..=20.0).contains(&file_gamma) {
        return;
    }
    let inv_gamma = 1.0 / file_gamma;
    let mut lut = [0u8; 256];
    for i in 0..256 {
        let linear = ((i as f64) / 255.0).powf(inv_gamma).clamp(0.0, 1.0);
        let srgb = if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        lut[i] = (srgb.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
    }
    for px in rgba.chunks_exact_mut(4) {
        px[0] = lut[px[0] as usize];
        px[1] = lut[px[1] as usize];
        px[2] = lut[px[2] as usize];
    }
}
