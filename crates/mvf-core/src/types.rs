use std::fmt;

/// Locked Stage 0 & pipeline resource limits.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LimitsConfig {
    /// Maximum accepted input file size in bytes (default: 25 MiB).
    pub max_file_bytes: usize,
    /// Maximum total pixel count `width * height` (default: 16,000,000).
    pub max_pixels: u64,
    /// Maximum width or height in pixels (default: 16,384).
    pub max_dim: u32,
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
            max_file_bytes: 25 * 1024 * 1024,
            max_pixels: 16_000_000,
            max_dim: 16_384,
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

/// Options controlling Module 2 X-Ray diagnostic inspection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InspectOptions {
    /// When true, render Light Mode (#FFFFFF), Dark Mode (#000000), and Raw RGB (alpha stripped)
    /// diagnostic 8-bit RGB buffers in `XRayReport::buffers`.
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

/// Supported image container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ImageFormat {
    Png,
    Jpeg,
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
    /// `sRGB` chunk coexists with `gAMA` outside canonical `45455 ± 10`.
    SrgbWithNonCanonicalGama { gama: u32 },
    /// `sRGB` chunk coexists with `cHRM` outside canonical sRGB `± 10`.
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

/// Objective Stage 0 container forensics report.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ForensicReport {
    pub format: ImageFormat,
    pub raw_width: u32,
    pub raw_height: u32,
    pub oriented_width: u32,
    pub oriented_height: u32,
    pub file_bytes: usize,
    pub clean_container_bytes: usize,
    pub trailing_bytes: usize,
    pub chunk_count: usize,
    pub ancillary_chunk_count: usize,
    pub idat_chunk_count: usize,
    pub total_idat_bytes: usize,
    pub jpeg_sos_count: usize,
    pub is_apng: bool,
    pub has_plte: bool,
    pub has_trns: bool,
    pub is_indexed_plte_trns: bool,
    pub has_jpeg_mpf: bool,
    pub has_exif: bool,
    pub exif_orientation: u8,
    pub cicp: Option<CicpInfo>,
    pub icc_cicp: Option<CicpInfo>,
    pub has_icc_profile: bool,
    pub icc_profile_bytes: usize,
    pub icc_is_non_srgb: bool,
    pub has_srgb_chunk: bool,
    pub srgb_rendering_intent: Option<u8>,
    pub gama: Option<u32>,
    pub chrm: Option<ChrmInfo>,
    pub valid_phys: Option<PhysInfo>,
    pub text_summary: TextChunkSummary,
    pub color_authority: ColorAuthority,
    pub color_conflicts: Vec<ColorConflict>,
    pub has_hdr_cicp: bool,
    pub png_color_type: Option<u8>,
    pub png_bit_depth: Option<u8>,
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

/// Module 2 objective pixel X-Ray diagnostics.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct XRayReport {
    pub width: u32,
    pub height: u32,
    pub total_pixels: u64,
    pub zero_alpha_pixel_count: u64,
    pub zero_alpha_non_uniform_rgb_count: u64,
    pub zero_alpha_non_uniform_rgb_pct: f64,
    pub semi_transparent_pixel_count: u64,
    pub has_semi_transparent_pixels: bool,
    pub buffers: Option<XRayBuffers>,
}

/// Combined Stage 0 + Module 2 inspection report.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InspectReport {
    pub forensics: ForensicReport,
    pub xray: XRayReport,
}

/// Deterministic canonical PNG output from Mode A (`design_clean`) or Mode B (`ai_safe_export`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CleanOutput {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub preserved_phys: Option<PhysInfo>,
    pub forensics: ForensicReport,
}

/// Typed error enumeration distinguishing Stage 0 / policy guard rejections from decode errors.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MvfError {
    FileTooLarge { size: usize, limit: usize },
    UnsupportedFormat,
    DimensionsExceeded { width: u32, height: u32, limit: u32 },
    PixelsExceeded { pixels: u64, limit: u64 },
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
    /// Stable machine-readable reason code for Table 3 reporting.
    pub fn reason_code(&self) -> &'static str {
        match self {
            MvfError::FileTooLarge { .. } => "FILE_TOO_LARGE",
            MvfError::UnsupportedFormat => "UNSUPPORTED_FORMAT",
            MvfError::DimensionsExceeded { .. } => "DIM_EXCEEDED",
            MvfError::PixelsExceeded { .. } => "PIXELS_EXCEEDED",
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
            MvfError::InvalidCrc { .. } => "INVALID_PNG_CRC",
            MvfError::CorruptContainer(_) => "CORRUPT_CONTAINER",
            MvfError::DecodeError(_) => "DECODE_ERROR",
            MvfError::ColorProfileError(_) => "COLOR_PROFILE_ERROR",
            MvfError::EncodeError(_) => "ENCODE_ERROR",
        }
    }

    /// Returns true if this error is an intentional Stage 0 / fail-closed policy guard rejection
    /// rather than a container corruption or pixel decoder error.
    pub fn is_guard_rejection(&self) -> bool {
        matches!(
            self,
            MvfError::FileTooLarge { .. }
                | MvfError::UnsupportedFormat
                | MvfError::DimensionsExceeded { .. }
                | MvfError::PixelsExceeded { .. }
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
            MvfError::UnsupportedFormat => write!(f, "unsupported image format"),
            MvfError::DimensionsExceeded {
                width,
                height,
                limit,
            } => write!(f, "dimensions {}x{} exceed max_dim {}", width, height, limit),
            MvfError::PixelsExceeded { pixels, limit } => {
                write!(f, "pixel count {} exceeds max_pixels {}", pixels, limit)
            }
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
                write!(f, "fail-closed on HDR transfer function (cICP transfer={})", transfer)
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
