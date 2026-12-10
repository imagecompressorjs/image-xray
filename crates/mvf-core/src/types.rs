use std::fmt;

/// Current three-phase report schema version.
pub const SCHEMA_VERSION: &str = "1.2.0";

/// Locked Stage 0 and pipeline resource limits.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LimitsConfig {
    /// Maximum accepted input file size in bytes (default: 64 MiB).
    pub max_file_bytes: usize,
    /// Maximum total pixel count `width * height` (default: 16,000,000).
    pub max_pixels: u64,
    /// Maximum width or height in pixels (default: 16,384).
    pub max_dim: u32,
    /// Optional per-axis maximum width enforced in addition to `max_dim`.
    pub max_width: Option<u32>,
    /// Optional per-axis maximum height enforced in addition to `max_dim`.
    pub max_height: Option<u32>,
    /// Optional conservative peak memory ceiling enforced in Stage 0 before decode.
    pub max_estimated_peak_bytes: Option<u64>,
    /// Default maximum aspect ratio `max(w, h) / min(w, h)` (default: 16).
    pub max_aspect_ratio: u32,
    /// Relaxed maximum aspect ratio when `min(w, h) >= long_screen_min_dim` (default: 20).
    pub max_aspect_ratio_long_screen: u32,
    /// Minimum short-side dimension to qualify for relaxed mobile screenshot aspect ratio (default: 256).
    pub long_screen_min_dim: u32,
    /// Maximum total PNG chunks or JPEG markers (default: 2,048).
    pub max_chunks: usize,
    /// Maximum ancillary chunks/segments (default: 64).
    pub max_ancillary_chunks: usize,
    /// Maximum compressed `iCCP` payload bytes (default: 2 MiB).
    pub max_iccp_compressed: usize,
    /// Maximum decompressed ICC profile bytes (default: 4 MiB).
    pub max_iccp_decompressed: usize,
    /// Maximum JPEG SOS scan count (default: 16).
    pub max_progressive_scans: usize,
    /// Maximum product `u64(pixels) * u64(sos_count)` (default: 64,000,000).
    pub max_progressive_pixel_scans: u64,
    /// Maximum IDAT chunk count allowed without enforcing `min_avg_idat_bytes` (default: 16).
    pub max_idat_chunks_unbounded: usize,
    /// Minimum average IDAT chunk payload size in bytes when `idat_chunk_count > max_idat_chunks_unbounded` (default: 1,024).
    pub min_avg_idat_bytes: usize,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_file_bytes: 64 * 1024 * 1024,
            max_pixels: 16_000_000,
            max_dim: 16_384,
            max_width: None,
            max_height: None,
            max_estimated_peak_bytes: None,
            max_aspect_ratio: 16,
            max_aspect_ratio_long_screen: 20,
            long_screen_min_dim: 256,
            max_chunks: 2_048,
            max_ancillary_chunks: 64,
            max_iccp_compressed: 2 * 1024 * 1024,
            max_iccp_decompressed: 4 * 1024 * 1024,
            max_progressive_scans: 16,
            max_progressive_pixel_scans: 64_000_000,
            max_idat_chunks_unbounded: 16,
            min_avg_idat_bytes: 1_024,
        }
    }
}

/// Options for zero-decode Stage 0 `preflight()` inspection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PreflightOptions {
    /// Optional caller-claimed MIME type (e.g. `"image/png"`, `"image/jpeg"`).
    pub expected_mime: Option<String>,
    /// Optional caller-supplied filename used to check extension vs. sniffed container magic.
    pub filename: Option<String>,
}

/// Options controlling Module 2 X-Ray diagnostic inspection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InspectOptions {
    /// When true, render Light Mode (#FFFFFF), Dark Mode (#000000), and Raw RGB (alpha stripped)
    /// diagnostic 8-bit RGB buffers in `PixelInspectionReport::buffers`.
    pub include_xray_buffers: bool,
}

/// Options for Mode B (`ai_safe_export`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AiSafeOptions {
    /// Solid 8-bit sRGB background color for unconditional alpha flattening (default: white `[255, 255, 255]`).
    pub background_rgb: [u8; 3],
    /// Optional maximum output width for exact box/area downscaling.
    pub max_width: Option<u32>,
    /// Optional maximum output height for exact box/area downscaling.
    pub max_height: Option<u32>,
}

impl Default for AiSafeOptions {
    fn default() -> Self {
        Self {
            background_rgb: [255, 255, 255],
            max_width: None,
            max_height: None,
        }
    }
}

/// Sanitization mode for raw pixel export (`clean_raw_pixels`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum CleanMode {
    DesignClean,
    AiSafeExport,
}

impl CleanMode {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            CleanMode::DesignClean => "design_clean",
            CleanMode::AiSafeExport => "ai_safe_export",
        }
    }
}

/// Options for self-describing raw pixel sanitization (`clean_raw_pixels`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RawCleanOptions {
    pub mode: CleanMode,
    /// Optional maximum long edge; strict short-circuit no-op when `max(w, h) <= max_edge`.
    pub max_long_edge: Option<u32>,
    /// Solid 8-bit sRGB background color used when `mode == CleanMode::AiSafeExport`.
    pub background_rgb: [u8; 3],
}

impl Default for RawCleanOptions {
    fn default() -> Self {
        Self {
            mode: CleanMode::DesignClean,
            max_long_edge: None,
            background_rgb: [255, 255, 255],
        }
    }
}

/// Self-describing sanitized raw pixel buffer returned by `clean_raw_pixels` without PNG encoding.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RawCleanOutput {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// 3 for RGB, 4 for RGBA.
    pub channels: u8,
    /// `"straight"` or `"opaque"`.
    pub alpha_mode: &'static str,
    /// Always `"sRGB"`.
    pub color_space: &'static str,
    pub exif_applied: bool,
    pub report: InspectReport,
}

/// Supported image container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum ImageFormat {
    Png,
    Jpeg,
}

impl ImageFormat {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpeg",
        }
    }
}

/// Severity level for structured `Finding` records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum FindingSeverity {
    Reject,
    Warn,
    Info,
}

/// Machine-readable diagnostic finding emitted by Stage 0, Stage 1, or Stage 2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Finding {
    pub code: String,
    pub severity: FindingSeverity,
    pub message: String,
}

/// Checked resource and peak-memory estimate derived strictly from Stage 0 headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ResourceEstimate {
    pub pixel_count: u64,
    pub decoded_rgb_bytes: u64,
    pub decoded_rgba_bytes: u64,
    pub estimated_peak_bytes: u64,
}

/// Header-level metadata and privacy category flags (zero pixel decode, zero raw metadata values).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MetadataCategories {
    pub exif: bool,
    pub gps: bool,
    pub icc_profile: bool,
    pub text_chunks: bool,
    pub xmp_or_iptc: bool,
    pub embedded_thumbnail: bool,
    pub apng: bool,
    pub mpf: bool,
    pub trailing_bytes: bool,
}

impl MetadataCategories {
    #[inline]
    pub const fn has_privacy_metadata(&self) -> bool {
        self.exif
            || self.gps
            || self.text_chunks
            || self.xmp_or_iptc
            || self.embedded_thumbnail
    }
}

/// Validated PNG `pHYs` physical pixel dimensions (meters unit only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PhysInfo {
    pub ppu_x: u32,
    pub ppu_y: u32,
    pub unit: u8,
}

/// 4-byte Coding-Independent Code Points (ITU-T H.273 / PNG 3rd Edition `cICP`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CicpInfo {
    pub colour_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub video_full_range_flag: u8,
}

impl CicpInfo {
    /// Returns true if this cICP tuple represents canonical full-range sRGB (`[1, 13, 0, 1]`).
    #[inline]
    pub const fn is_srgb(self) -> bool {
        self.colour_primaries == 1
            && self.transfer_characteristics == 13
            && self.matrix_coefficients == 0
            && self.video_full_range_flag == 1
    }

    /// Returns true if the transfer function is HDR PQ (16) or HLG (18).
    #[inline]
    pub const fn is_hdr_transfer(self) -> bool {
        self.transfer_characteristics == 16 || self.transfer_characteristics == 18
    }
}

/// PNG `cHRM` primary chromaticities (scaled by 100,000).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ChrmInfo {
    pub white_x: u32,
    pub white_y: u32,
    pub red_x: u32,
    pub red_y: u32,
    pub green_x: u32,
    pub green_y: u32,
    pub blue_x: u32,
    pub blue_y: u32,
}

/// Authoritative color space source per W3C PNG Third Edition precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ColorAuthority {
    Cicp,
    Iccp,
    Srgb,
    GamaChrm,
    UntaggedSrgb,
}

/// Strictly factual, specification-level color chunk conflicts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ColorConflict {
    /// `iCCP` and `sRGB` chunks coexist in the same PNG.
    IccpWithSrgb,
    /// `sRGB` chunk coexists with `gAMA` outside canonical `45455 +/- 10`.
    SrgbWithNonCanonicalGama { gama: u32 },
    /// `sRGB` chunk coexists with `cHRM` outside canonical sRGB `+/- 10`.
    SrgbWithNonCanonicalChrm,
    /// `cICP` coexists with a disagreeing `iCCP` profile.
    CicpDisagreesWithIccp,
    /// Non-sRGB `cICP` coexists with `sRGB` chunk.
    CicpDisagreesWithSrgb,
    /// Duplicate color chunks of the exact same 4-byte chunk type.
    DuplicateColorChunk { chunk_type: [u8; 4], count: usize },
}

/// Bounded summary of PNG textual chunks recorded WITHOUT inflating compressed payloads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TextChunkSummary {
    pub text_chunks: usize,
    pub text_bytes: usize,
    pub ztxt_chunks: usize,
    pub ztxt_bytes: usize,
    pub itxt_chunks: usize,
    pub itxt_bytes: usize,
}

impl TextChunkSummary {
    #[inline]
    pub const fn has_any(&self) -> bool {
        self.text_chunks > 0 || self.ztxt_chunks > 0 || self.itxt_chunks > 0
    }
}

/// Phase 1 (Stage 0) zero-decode container structural report.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StructuralReport {
    pub format: ImageFormat,
    /// Upright oriented width (after applying EXIF orientation).
    pub width: u32,
    /// Upright oriented height (after applying EXIF orientation).
    pub height: u32,
    /// Stored container width prior to EXIF orientation.
    pub raw_width: u32,
    /// Stored container height prior to EXIF orientation.
    pub raw_height: u32,
    pub file_bytes: usize,
    pub clean_container_bytes: usize,
    pub trailing_bytes: usize,
    pub bit_depth: Option<u8>,
    pub color_type: Option<u8>,
    pub chunk_count: usize,
    pub ancillary_chunk_count: usize,
    pub idat_chunk_count: usize,
    pub total_idat_bytes: usize,
    pub jpeg_sos_count: usize,
    pub exif_orientation: u8,
    pub has_apng: bool,
    pub has_mpf: bool,
    pub has_plte: bool,
    pub has_plte_trns: bool,
    pub has_trns: bool,
    pub cicp: Option<CicpInfo>,
    pub icc_cicp: Option<CicpInfo>,
    pub has_iccp: bool,
    pub icc_profile_bytes: usize,
    pub has_srgb: bool,
    pub srgb_rendering_intent: Option<u8>,
    pub gama: Option<u32>,
    pub chrm: Option<ChrmInfo>,
    pub has_non_srgb_icc: bool,
    pub has_hdr_cicp: bool,
    pub color_authority: ColorAuthority,
    pub color_conflicts: Vec<ColorConflict>,
    pub phys: Option<PhysInfo>,
    pub text_summary: TextChunkSummary,
    pub metadata: MetadataCategories,
    pub resources: ResourceEstimate,
}

/// Optional diagnostic RGB views produced by Module 2 X-Ray.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct XRayBuffers {
    pub width: u32,
    pub height: u32,
    /// 3-byte-per-pixel RGB composited onto `#FFFFFF`.
    pub light_composite_rgb: Vec<u8>,
    /// 3-byte-per-pixel RGB composited onto `#000000`.
    pub dark_composite_rgb: Vec<u8>,
    /// 3-byte-per-pixel raw RGB with alpha stripped (reveals hidden `alpha == 0` RGB).
    pub raw_rgb_alpha_stripped: Vec<u8>,
}

/// Phase 2 (Stage 1) pixel-level alpha and hidden-RGB diagnostics.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PixelInspectionReport {
    pub zero_alpha_pixel_count: u64,
    pub zero_alpha_non_uniform_rgb_count: u64,
    pub zero_alpha_non_uniform_rgb_pct: f64,
    pub semi_transparent_pixel_count: u64,
    pub has_semi_transparent: bool,
    pub all_alpha_opaque: bool,
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub buffers: Option<XRayBuffers>,
}

/// Phase 3 (Stage 2) completed sanitization actions summary.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SanitizationReport {
    pub mode: String,
    pub exif_applied: bool,
    pub color_normalized_to_srgb: bool,
    pub downscaled: bool,
    pub removed_categories: Vec<String>,
}

/// Versioned three-phase inspection and sanitization report (`schema_version = "1.2.0"`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InspectReport {
    pub schema_version: String,
    pub structural: StructuralReport,
    pub pixel_inspection: Option<PixelInspectionReport>,
    pub sanitization: Option<SanitizationReport>,
    pub findings: Vec<Finding>,
}

/// Alias for the versioned v1.2.0 three-phase report.
pub type MvfReport = InspectReport;

/// Deterministic canonical PNG output from Mode A (`design_clean`) or Mode B (`ai_safe_export`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CleanOutput {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub preserved_phys: Option<PhysInfo>,
    pub report: InspectReport,
}

/// Typed error enumeration distinguishing Stage 0 / policy guard rejections from decode errors.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MvfError {
    FileTooLarge { size: usize, limit: usize },
    UnsupportedFormat { detected: String },
    DimensionsExceeded { width: u32, height: u32, limit: u32 },
    PixelsExceeded { pixels: u64, limit: u64 },
    EstimatedMemoryExceeded { estimated: u64, limit: u64 },
    AspectRatioExceeded { width: u32, height: u32, max_ratio: u32 },
    ChunkLimitExceeded { count: usize, limit: usize },
    AncillaryChunkLimitExceeded { count: usize, limit: usize },
    IdatFlood { chunks: usize, avg_bytes: usize },
    DecompressionBomb { limit: u64 },
    IccpTooLarge { size: usize, limit: usize },
    ProgressiveScanLimitExceeded { scans: usize, pixel_scans: u64 },
    ExifCycle,
    UnsupportedHdrTransfer { transfer: u8 },
    UnsupportedCicp { cicp: CicpInfo },
    UnsupportedColorSpace(String),
    UnsupportedSof(u8),
    InvalidCrc { chunk_type: [u8; 4] },
    CorruptContainer(String),
    DecodeError(String),
    ColorProfileError(String),
    EncodeError(String),
}

impl MvfError {
    /// Stable documented machine-readable code shared across API errors and findings.
    pub fn code(&self) -> &'static str {
        match self {
            MvfError::FileTooLarge { .. } => "FILE_TOO_LARGE",
            MvfError::UnsupportedFormat { .. } => "UNSUPPORTED_FORMAT",
            MvfError::DimensionsExceeded { .. } => "DIM_EXCEEDED",
            MvfError::PixelsExceeded { .. } => "PIXELS_EXCEEDED",
            MvfError::EstimatedMemoryExceeded { .. } => "ESTIMATED_MEMORY_EXCEEDED",
            MvfError::AspectRatioExceeded { .. } => "ASPECT_RATIO_EXCEEDED",
            MvfError::ChunkLimitExceeded { .. } => "CHUNK_LIMIT_EXCEEDED",
            MvfError::AncillaryChunkLimitExceeded { .. } => "ANCILLARY_CHUNK_LIMIT",
            MvfError::IdatFlood { .. } => "IDAT_FLOOD",
            MvfError::DecompressionBomb { .. } => "DECOMPRESSION_BOMB",
            MvfError::IccpTooLarge { .. } => "ICCP_TOO_LARGE",
            MvfError::ProgressiveScanLimitExceeded { .. } => "PROGRESSIVE_SCAN_LIMIT",
            MvfError::ExifCycle => "EXIF_CYCLE",
            MvfError::UnsupportedHdrTransfer { .. } => "UNSUPPORTED_HDR_TRANSFER",
            MvfError::UnsupportedCicp { .. } => "UNSUPPORTED_CICP",
            MvfError::UnsupportedColorSpace(_) => "UNSUPPORTED_COLORSPACE",
            MvfError::UnsupportedSof(_) => "UNSUPPORTED_JPEG_SOF",
            MvfError::InvalidCrc { .. } => "PNG_CRC_FAIL",
            MvfError::CorruptContainer(_) => "CORRUPT_CONTAINER",
            MvfError::DecodeError(_) => "DECODE_ERROR",
            MvfError::ColorProfileError(_) => "COLOR_PROFILE_ERROR",
            MvfError::EncodeError(_) => "ENCODE_ERROR",
        }
    }

    /// Alias for [`MvfError::code`] retained for Table 3 stress-harness compatibility.
    #[inline]
    pub fn reason_code(&self) -> &'static str {
        self.code()
    }

    /// Returns true if this error is an intentional Stage 0 / fail-closed policy guard rejection
    /// rather than a container corruption or pixel decoder error.
    pub fn is_guard_rejection(&self) -> bool {
        matches!(
            self,
            MvfError::FileTooLarge { .. }
                | MvfError::UnsupportedFormat { .. }
                | MvfError::DimensionsExceeded { .. }
                | MvfError::PixelsExceeded { .. }
                | MvfError::EstimatedMemoryExceeded { .. }
                | MvfError::AspectRatioExceeded { .. }
                | MvfError::ChunkLimitExceeded { .. }
                | MvfError::AncillaryChunkLimitExceeded { .. }
                | MvfError::IdatFlood { .. }
                | MvfError::DecompressionBomb { .. }
                | MvfError::IccpTooLarge { .. }
                | MvfError::ProgressiveScanLimitExceeded { .. }
                | MvfError::ExifCycle
                | MvfError::UnsupportedHdrTransfer { .. }
                | MvfError::UnsupportedCicp { .. }
                | MvfError::UnsupportedColorSpace(_)
                | MvfError::UnsupportedSof(_)
        )
    }
}

impl fmt::Display for MvfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MvfError::FileTooLarge { size, limit } => {
                write!(f, "file size {} exceeds limit {}", size, limit)
            }
            MvfError::UnsupportedFormat { detected } => write!(
                f,
                "Unsupported format detected: {} (only PNG and JPEG are supported)",
                detected
            ),
            MvfError::DimensionsExceeded {
                width,
                height,
                limit,
            } => write!(f, "dimensions {}x{} exceed limit {}", width, height, limit),
            MvfError::PixelsExceeded { pixels, limit } => {
                write!(f, "pixel count {} exceeds max_pixels {}", pixels, limit)
            }
            MvfError::EstimatedMemoryExceeded { estimated, limit } => write!(
                f,
                "estimated peak memory {} bytes exceeds limit {} bytes",
                estimated, limit
            ),
            MvfError::AspectRatioExceeded {
                width,
                height,
                max_ratio,
            } => write!(
                f,
                "aspect ratio for {}x{} exceeds max ratio {}:1",
                width, height, max_ratio
            ),
            MvfError::ChunkLimitExceeded { count, limit } => {
                write!(f, "chunk/marker count {} exceeds limit {}", count, limit)
            }
            MvfError::AncillaryChunkLimitExceeded { count, limit } => {
                write!(f, "ancillary chunk count {} exceeds limit {}", count, limit)
            }
            MvfError::IdatFlood { chunks, avg_bytes } => write!(
                f,
                "IDAT flood detected: {} chunks with average {} bytes/chunk",
                chunks, avg_bytes
            ),
            MvfError::DecompressionBomb { limit } => {
                write!(f, "zlib decompression output exceeded strict cap {} bytes", limit)
            }
            MvfError::IccpTooLarge { size, limit } => {
                write!(f, "ICC profile size {} exceeds limit {}", size, limit)
            }
            MvfError::ProgressiveScanLimitExceeded { scans, pixel_scans } => write!(
                f,
                "progressive JPEG scan limit exceeded: {} scans ({} pixel-scans)",
                scans, pixel_scans
            ),
            MvfError::ExifCycle => write!(f, "EXIF/TIFF IFD offset cycle detected"),
            MvfError::UnsupportedHdrTransfer { transfer } => {
                write!(
                    f,
                    "fail-closed on HDR transfer function (cICP transfer={})",
                    transfer
                )
            }
            MvfError::UnsupportedCicp { cicp } => write!(
                f,
                "fail-closed on unsupported cICP [{}, {}, {}, {}]",
                cicp.colour_primaries,
                cicp.transfer_characteristics,
                cicp.matrix_coefficients,
                cicp.video_full_range_flag
            ),
            MvfError::UnsupportedColorSpace(cs) => {
                write!(f, "unsupported color space: {}", cs)
            }
            MvfError::UnsupportedSof(marker) => {
                write!(f, "unsupported JPEG SOF marker 0xFF{:02X}", marker)
            }
            MvfError::InvalidCrc { chunk_type } => {
                let name = String::from_utf8_lossy(chunk_type);
                write!(f, "invalid CRC-32 in PNG chunk '{}'", name)
            }
            MvfError::CorruptContainer(msg) => write!(f, "corrupt container: {}", msg),
            MvfError::DecodeError(msg) => write!(f, "decode error: {}", msg),
            MvfError::ColorProfileError(msg) => write!(f, "color profile error: {}", msg),
            MvfError::EncodeError(msg) => write!(f, "encode error: {}", msg),
        }
    }
}

impl std::error::Error for MvfError {}
