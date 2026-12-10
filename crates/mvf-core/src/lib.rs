#![forbid(unsafe_code)]

//! `mvf-core`: Pure-Rust, WASM-ready Stage 0 preflight inspection, pixel X-Ray diagnostics,
//! self-describing raw pixel export, and deterministic two-mode PNG cleaner (`design_clean` and
//! `ai_safe_export`).
//!
//! All public entrypoints operate strictly on `&[u8]` byte slices with zero OS dependencies,
//! compiling cleanly for `wasm32-unknown-unknown`.

pub mod color;
pub mod decode;
pub mod encode;
pub mod exif;
pub mod stage0;
pub mod synthetic;
pub mod transform;
pub mod types;

pub use types::{
    AiSafeOptions, ChrmInfo, CicpInfo, CleanMode, CleanOutput, ColorAuthority, ColorConflict,
    Finding, FindingSeverity, ImageFormat, InspectOptions, InspectReport, LimitsConfig,
    MetadataCategories, MvfError, MvfReport, PhysInfo, PixelInspectionReport, PreflightOptions,
    RawCleanOptions, RawCleanOutput, ResourceEstimate, SanitizationReport, StructuralReport,
    TextChunkSummary, XRayBuffers, SCHEMA_VERSION,
};

fn append_pixel_findings(findings: &mut Vec<Finding>, pixel_inspection: &PixelInspectionReport) {
    if pixel_inspection.zero_alpha_non_uniform_rgb_count > 0 {
        findings.push(Finding {
            code: "HIDDEN_ALPHA_RGB".to_string(),
            severity: FindingSeverity::Warn,
            message: format!(
                "{} transparent pixels ({:.1}%) contain non-zero hidden RGB values",
                pixel_inspection.zero_alpha_non_uniform_rgb_count,
                pixel_inspection.zero_alpha_non_uniform_rgb_pct
            ),
        });
    }
}

fn collect_removed_categories(
    structural: &StructuralReport,
    pixel_inspection: &PixelInspectionReport,
) -> Vec<String> {
    let mut removed = Vec::new();
    let m = &structural.metadata;
    if m.exif {
        removed.push("exif".to_string());
    }
    if m.gps {
        removed.push("gps".to_string());
    }
    if m.icc_profile {
        removed.push("icc_profile".to_string());
    }
    if m.text_chunks {
        removed.push("text_chunks".to_string());
    }
    if m.xmp_or_iptc {
        removed.push("xmp_or_iptc".to_string());
    }
    if m.embedded_thumbnail {
        removed.push("embedded_thumbnail".to_string());
    }
    if m.apng {
        removed.push("apng".to_string());
    }
    if m.mpf {
        removed.push("mpf".to_string());
    }
    if m.trailing_bytes {
        removed.push("trailing_bytes".to_string());
    }
    if pixel_inspection.zero_alpha_non_uniform_rgb_count > 0 {
        removed.push("hidden_alpha_rgb".to_string());
    }
    removed.sort();
    removed.dedup();
    removed
}

/// Zero-decode Stage 0 preflight inspection.
///
/// Runs container framing guards, magic-byte sniffing, format-mismatch checks, checked peak memory
/// estimation, and header-level metadata category detection without invoking `png::Decoder`,
/// `zune-jpeg`, or allocating any pixel buffer.
pub fn preflight(
    input: &[u8],
    limits: &LimitsConfig,
    opts: &PreflightOptions,
) -> Result<InspectReport, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    let findings = stage0::build_structural_findings(&s0.structural, Some(opts));
    Ok(InspectReport {
        schema_version: SCHEMA_VERSION.to_string(),
        structural: s0.structural,
        pixel_inspection: None,
        sanitization: None,
        findings,
    })
}

/// Stage 0 + Stage 1 pixel inspection entrypoint with optional preflight MIME/filename checks.
pub fn inspect_with_preflight(
    input: &[u8],
    limits: &LimitsConfig,
    opts: &InspectOptions,
    preflight_opts: &PreflightOptions,
) -> Result<InspectReport, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    let decoded = decode::decode_to_straight_rgba(input, &s0, limits)?;
    let (oriented_rgba, width, height) = transform::bake_exif_orientation(
        decoded.rgba,
        decoded.width,
        decoded.height,
        s0.structural.exif_orientation,
    );
    let pixel_inspection = transform::compute_pixel_inspection(&oriented_rgba, width, height, opts);
    let mut findings = stage0::build_structural_findings(&s0.structural, Some(preflight_opts));
    append_pixel_findings(&mut findings, &pixel_inspection);

    Ok(InspectReport {
        schema_version: SCHEMA_VERSION.to_string(),
        structural: s0.structural,
        pixel_inspection: Some(pixel_inspection),
        sanitization: None,
        findings,
    })
}

/// Stage 0 + Stage 1 pixel inspection entrypoint.
///
/// Runs all pre-decode container framing guards, records objective structural facts, decodes to
/// straight 8-bit RGBA (preserving `alpha == 0` RGB values), bakes EXIF orientation for upright
/// diagnostic views, and computes pixel inspection metrics.
///
/// Intentionally succeeds on HDR `cICP` images so callers receive exact `cICP` codes,
/// `UNSUPPORTED_HDR_TRANSFER` finding, and pixel diagnostics without failing closed.
pub fn inspect(
    input: &[u8],
    limits: &LimitsConfig,
    opts: &InspectOptions,
) -> Result<InspectReport, MvfError> {
    inspect_with_preflight(input, limits, opts, &PreflightOptions::default())
}

/// Sanitizes an image directly to a self-describing raw 8-bit sRGB pixel buffer without PNG encoding.
///
/// - Enforces Stage 0 guards and fail-closed HDR `cICP`/ICC gate.
/// - Computes Stage 1 pixel inspection diagnostics prior to scrubbing or flattening.
/// - Bakes EXIF Orientation `0x0112` to upright pixel geometry and normalizes color to 8-bit sRGB.
/// - Optionally downscales via exact integer area-averaging when `opts.max_long_edge` is exceeded
///   (alpha-weighted for `DesignClean` RGBA prior to 2-px ping-pong edge bleed; strict short-circuit
///   no-op when already within bounds).
pub fn clean_raw_pixels(
    input: &[u8],
    limits: &LimitsConfig,
    opts: &RawCleanOptions,
) -> Result<RawCleanOutput, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    color::validate_cleanable_color(&s0.structural)?;

    let mut decoded = decode::decode_to_straight_rgba(input, &s0, limits)?;
    let pixel_inspection = transform::compute_pixel_inspection(
        &decoded.rgba,
        decoded.width,
        decoded.height,
        &InspectOptions::default(),
    );

    let color_normalized_to_srgb =
        color::bake_to_srgb_in_place(&mut decoded.rgba, &s0, decoded.input_was_cmyk)?;

    let exif_applied = (2..=8).contains(&s0.structural.exif_orientation);
    let (oriented_rgba, width, height) = transform::bake_exif_orientation(
        decoded.rgba,
        decoded.width,
        decoded.height,
        s0.structural.exif_orientation,
    );

    let (pixels, out_w, out_h, channels, alpha_mode, downscaled) = match opts.mode {
        CleanMode::DesignClean => {
            let (target_w, target_h) = match opts.max_long_edge {
                Some(max_edge) if max_edge > 0 => {
                    transform::compute_long_edge_dimensions(width, height, max_edge)
                }
                _ => (width, height),
            };
            let did_downscale = target_w != width || target_h != height;
            let working_rgba = if did_downscale {
                transform::downscale_rgba_alpha_weighted_exact_box(
                    &oriented_rgba,
                    width,
                    height,
                    target_w,
                    target_h,
                )
            } else {
                oriented_rgba
            };
            let (cleaned, has_alpha) =
                transform::design_clean_scrub_and_bleed(&working_rgba, target_w, target_h);
            let ch: u8 = if has_alpha { 4 } else { 3 };
            let am = if has_alpha { "straight" } else { "opaque" };
            (cleaned, target_w, target_h, ch, am, did_downscale)
        }
        CleanMode::AiSafeExport => {
            let max_edge = opts.max_long_edge.filter(|&e| e > 0);
            let ai_opts = AiSafeOptions {
                background_rgb: opts.background_rgb,
                max_width: max_edge,
                max_height: max_edge,
            };
            let (rgb_bytes, dst_w, dst_h) =
                transform::ai_safe_flatten_and_downscale(&oriented_rgba, width, height, &ai_opts);
            let did_downscale = dst_w != width || dst_h != height;
            (rgb_bytes, dst_w, dst_h, 3u8, "opaque", did_downscale)
        }
    };

    let stride = out_w
        .checked_mul(channels as u32)
        .ok_or_else(|| MvfError::EncodeError("raw pixel stride overflow".to_string()))?;

    let removed_categories = collect_removed_categories(&s0.structural, &pixel_inspection);
    let mut findings = stage0::build_structural_findings(&s0.structural, None);
    append_pixel_findings(&mut findings, &pixel_inspection);

    let report = InspectReport {
        schema_version: SCHEMA_VERSION.to_string(),
        structural: s0.structural,
        pixel_inspection: Some(pixel_inspection),
        sanitization: Some(SanitizationReport {
            mode: opts.mode.as_str().to_string(),
            exif_applied,
            color_normalized_to_srgb,
            downscaled,
            removed_categories,
        }),
        findings,
    };

    Ok(RawCleanOutput {
        pixels,
        width: out_w,
        height: out_h,
        stride,
        channels,
        alpha_mode,
        color_space: "sRGB",
        exif_applied,
        report,
    })
}

/// Mode A - `design_clean`:
///
/// - Enforces Stage 0 guards and fail-closed HDR `cICP`/ICC gate.
/// - Bakes authoritative ICC/color to 8-bit sRGB (RGB only; alpha untouched; zero-drift bypass for sRGB).
/// - Bakes EXIF Orientation `0x0112` to upright pixel geometry.
/// - Runs Step A unconditional `alpha == 0` scrub + Step B two-pass ping-pong 8-connected outward bleed.
/// - Emits deterministic canonical PNG (Color Type 2 RGB if fully opaque, else Color Type 6 RGBA),
///   preserving valid 9-byte `pHYs` ONLY and stripping all other ancillary chunks and trailing bytes.
/// - Guarantees bit-exact idempotence: `design_clean(&design_clean(x).png_bytes) == design_clean(x)`.
pub fn design_clean(input: &[u8], limits: &LimitsConfig) -> Result<CleanOutput, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    color::validate_cleanable_color(&s0.structural)?;

    let mut decoded = decode::decode_to_straight_rgba(input, &s0, limits)?;
    let pixel_inspection = transform::compute_pixel_inspection(
        &decoded.rgba,
        decoded.width,
        decoded.height,
        &InspectOptions::default(),
    );

    let color_normalized_to_srgb =
        color::bake_to_srgb_in_place(&mut decoded.rgba, &s0, decoded.input_was_cmyk)?;

    let exif_applied = (2..=8).contains(&s0.structural.exif_orientation);
    let (oriented_rgba, width, height) = transform::bake_exif_orientation(
        decoded.rgba,
        decoded.width,
        decoded.height,
        s0.structural.exif_orientation,
    );

    let (pixel_bytes, has_alpha) =
        transform::design_clean_scrub_and_bleed(&oriented_rgba, width, height);

    let preserved_phys = s0.structural.phys;
    let png_bytes = encode::encode_canonical_png_with_profile(
        &pixel_bytes,
        width,
        height,
        has_alpha,
        preserved_phys,
        encode::EncodeProfile::Balanced,
    )?;

    let removed_categories = collect_removed_categories(&s0.structural, &pixel_inspection);
    let mut findings = stage0::build_structural_findings(&s0.structural, None);
    append_pixel_findings(&mut findings, &pixel_inspection);

    let report = InspectReport {
        schema_version: SCHEMA_VERSION.to_string(),
        structural: s0.structural,
        pixel_inspection: Some(pixel_inspection),
        sanitization: Some(SanitizationReport {
            mode: CleanMode::DesignClean.as_str().to_string(),
            exif_applied,
            color_normalized_to_srgb,
            downscaled: false,
            removed_categories,
        }),
        findings,
    };

    Ok(CleanOutput {
        png_bytes,
        width,
        height,
        has_alpha,
        preserved_phys,
        report,
    })
}

/// Mode B - `ai_safe_export`:
///
/// - Enforces Stage 0 guards and fail-closed HDR `cICP`/ICC gate.
/// - Bakes authoritative ICC/color to 8-bit sRGB and EXIF Orientation to upright geometry.
/// - Unconditionally flattens onto `opts.background_rgb` (default `[255, 255, 255]`) into opaque RGB.
/// - Optionally downscales to `(max_width, max_height)` via exact integer box/area averaging with
///   strict short-circuit no-op when already within bounds.
/// - Emits strict canonical Color Type 2 (RGB) PNG (`IHDR + IDAT + IEND` ONLY, always strips `pHYs`,
///   all ancillary chunks, and all trailing bytes).
/// - Guarantees bit-exact idempotence: `ai_safe_export(&ai_safe_export(x).png_bytes) == ai_safe_export(x)`.
pub fn ai_safe_export(
    input: &[u8],
    limits: &LimitsConfig,
    opts: &AiSafeOptions,
) -> Result<CleanOutput, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    color::validate_cleanable_color(&s0.structural)?;

    let mut decoded = decode::decode_to_straight_rgba(input, &s0, limits)?;
    let pixel_inspection = transform::compute_pixel_inspection(
        &decoded.rgba,
        decoded.width,
        decoded.height,
        &InspectOptions::default(),
    );

    let color_normalized_to_srgb =
        color::bake_to_srgb_in_place(&mut decoded.rgba, &s0, decoded.input_was_cmyk)?;

    let exif_applied = (2..=8).contains(&s0.structural.exif_orientation);
    let (oriented_rgba, width, height) = transform::bake_exif_orientation(
        decoded.rgba,
        decoded.width,
        decoded.height,
        s0.structural.exif_orientation,
    );

    let (rgb_bytes, out_w, out_h) =
        transform::ai_safe_flatten_and_downscale(&oriented_rgba, width, height, opts);
    let downscaled = out_w != width || out_h != height;

    // Mode B ALWAYS emits Color Type 2 RGB and ALWAYS strips pHYs.
    let png_bytes = encode::encode_canonical_png_with_profile(
        &rgb_bytes,
        out_w,
        out_h,
        false,
        None,
        encode::EncodeProfile::Fast,
    )?;

    let removed_categories = collect_removed_categories(&s0.structural, &pixel_inspection);
    let mut findings = stage0::build_structural_findings(&s0.structural, None);
    append_pixel_findings(&mut findings, &pixel_inspection);

    let report = InspectReport {
        schema_version: SCHEMA_VERSION.to_string(),
        structural: s0.structural,
        pixel_inspection: Some(pixel_inspection),
        sanitization: Some(SanitizationReport {
            mode: CleanMode::AiSafeExport.as_str().to_string(),
            exif_applied,
            color_normalized_to_srgb,
            downscaled,
            removed_categories,
        }),
        findings,
    };

    Ok(CleanOutput {
        png_bytes,
        width: out_w,
        height: out_h,
        has_alpha: false,
        preserved_phys: None,
        report,
    })
}
