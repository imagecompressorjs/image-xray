#![forbid(unsafe_code)]

//! `mvf-core`: Pure-Rust, WASM-ready Stage 0 pre-decode guard, Module 2 Pixel X-Ray inspector,
//! and Module 3 deterministic two-mode cleaner (`design_clean` & `ai_safe_export`).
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
    AiSafeOptions, ChrmInfo, CicpInfo, CleanOutput, ColorAuthority, ColorConflict, ForensicReport,
    ImageFormat, InspectOptions, InspectReport, LimitsConfig, MvfError, PhysInfo, TextChunkSummary,
    XRayBuffers, XRayReport,
};

/// Module 1 (Stage 0) + Module 2 (Pixel X-Ray) inspection entrypoint.
///
/// Runs all pre-decode container framing guards, records objective forensic facts, decodes to
/// straight 8-bit RGBA (preserving `alpha == 0` RGB values), bakes EXIF orientation for upright
/// diagnostic views, and computes X-Ray metrics.
///
/// Intentionally succeeds on HDR `cICP` images so callers receive exact forensic `cICP` codes
/// and X-Ray diagnostics without failing closed.
pub fn inspect(
    input: &[u8],
    limits: &LimitsConfig,
    opts: &InspectOptions,
) -> Result<InspectReport, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    let decoded = decode::decode_to_straight_rgba(input, &s0, limits)?;
    let (oriented_rgba, width, height) = transform::bake_exif_orientation(
        decoded.rgba,
        decoded.width,
        decoded.height,
        s0.forensics.exif_orientation,
    );
    let xray = transform::compute_xray(&oriented_rgba, width, height, opts);
    Ok(InspectReport {
        forensics: s0.forensics,
        xray,
    })
}

/// Mode A — `design_clean`:
///
/// - Enforces Stage 0 guards and fail-closed HDR `cICP`/ICC gate.
/// - Bakes authoritative ICC/color to 8-bit sRGB (RGB only; alpha untouched; zero-drift bypass for sRGB).
/// - Bakes EXIF Orientation `0x0112` to upright pixel geometry.
/// - Runs Step A unconditional `alpha == 0` scrub + Step B two-pass ping-pong 8-connected outward bleed.
/// - Emits deterministic canonical PNG (Color Type 2 RGB if fully opaque, else Color Type 6 RGBA),
///   preserving valid 9-byte `pHYs` ONLY and stripping all other ancillary chunks & trailing bytes.
/// - Guarantees bit-exact idempotence: `design_clean(&design_clean(x).png_bytes) == design_clean(x)`.
pub fn design_clean(input: &[u8], limits: &LimitsConfig) -> Result<CleanOutput, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    color::validate_cleanable_color(&s0.forensics)?;

    let mut decoded = decode::decode_to_straight_rgba(input, &s0, limits)?;
    color::bake_to_srgb_in_place(&mut decoded.rgba, &s0, decoded.input_was_cmyk)?;

    let (oriented_rgba, width, height) = transform::bake_exif_orientation(
        decoded.rgba,
        decoded.width,
        decoded.height,
        s0.forensics.exif_orientation,
    );

    let (pixel_bytes, has_alpha) =
        transform::design_clean_scrub_and_bleed(&oriented_rgba, width, height);

    let preserved_phys = s0.forensics.valid_phys;
    let png_bytes = encode::encode_canonical_png_with_profile(
        &pixel_bytes,
        width,
        height,
        has_alpha,
        preserved_phys,
        encode::EncodeProfile::Balanced,
    )?;

    Ok(CleanOutput {
        png_bytes,
        width,
        height,
        has_alpha,
        preserved_phys,
        forensics: s0.forensics,
    })
}

/// Mode B — `ai_safe_export`:
///
/// - Enforces Stage 0 guards and fail-closed HDR `cICP`/ICC gate.
/// - Bakes authoritative ICC/color to 8-bit sRGB and EXIF Orientation to upright geometry.
/// - Unconditionally flattens onto `opts.background_rgb` (default `[255, 255, 255]`) into opaque RGB.
/// - Optionally downscales to `(max_width, max_height)` via exact integer box/area averaging with
///   strict short-circuit no-op when already within bounds.
/// - Emits strict canonical Color Type 2 (RGB) PNG (`IHDR + IDAT + IEND` ONLY — always strips `pHYs`,
///   all ancillary chunks, and all trailing bytes).
/// - Guarantees bit-exact idempotence: `ai_safe_export(&ai_safe_export(x).png_bytes) == ai_safe_export(x)`.
pub fn ai_safe_export(
    input: &[u8],
    limits: &LimitsConfig,
    opts: &AiSafeOptions,
) -> Result<CleanOutput, MvfError> {
    let s0 = stage0::scan_container(input, limits)?;
    color::validate_cleanable_color(&s0.forensics)?;

    let mut decoded = decode::decode_to_straight_rgba(input, &s0, limits)?;
    color::bake_to_srgb_in_place(&mut decoded.rgba, &s0, decoded.input_was_cmyk)?;

    let (oriented_rgba, width, height) = transform::bake_exif_orientation(
        decoded.rgba,
        decoded.width,
        decoded.height,
        s0.forensics.exif_orientation,
    );

    let (rgb_bytes, out_w, out_h) =
        transform::ai_safe_flatten_and_downscale(&oriented_rgba, width, height, opts);

    // Mode B ALWAYS emits Color Type 2 RGB and ALWAYS strips pHYs.
    let png_bytes = encode::encode_canonical_png_with_profile(
        &rgb_bytes,
        out_w,
        out_h,
        false,
        None,
        encode::EncodeProfile::Fast,
    )?;

    Ok(CleanOutput {
        png_bytes,
        width: out_w,
        height: out_h,
        has_alpha: false,
        preserved_phys: None,
        forensics: s0.forensics,
    })
}
