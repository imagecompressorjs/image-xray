#![forbid(unsafe_code)]

//! Single-threaded WebAssembly bindings for `mvf-core`.
//!
//! All JS objects and structured errors are serialized via
//! `serde_wasm_bindgen::Serializer::json_compatible()` so JavaScript receives plain objects
//! and `null` values instead of `Map` or `undefined`.

use mvf_core::stage0;
use mvf_core::synthetic::{
    build_minimal_jpeg, build_raw_png, build_tiff_exif, compress_unfiltered_rows, make_ihdr,
};
use mvf_core::{
    AiSafeOptions, CleanMode, InspectOptions, InspectReport, LimitsConfig, MvfError,
    PreflightOptions, RawCleanOptions,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_wasm_bindgen::Serializer;
use wasm_bindgen::prelude::*;

/// Structured error returned to JavaScript for all Stage 0 guard rejections, HDR fail-closed
/// gates, invalid options, and container or pixel decode errors.
#[derive(Debug, Clone, Serialize)]
struct WasmError {
    code: String,
    message: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsLimitsOptions {
    max_file_bytes: Option<usize>,
    max_width: Option<u32>,
    max_height: Option<u32>,
    max_dim: Option<u32>,
    max_pixels: Option<u64>,
    max_estimated_peak_bytes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsCallOptions {
    limits: Option<JsLimitsOptions>,
    max_file_bytes: Option<usize>,
    max_width: Option<u32>,
    max_height: Option<u32>,
    max_dim: Option<u32>,
    max_pixels: Option<u64>,
    max_estimated_peak_bytes: Option<u64>,
    expected_mime: Option<String>,
    filename: Option<String>,
    mode: Option<String>,
    max_long_edge: Option<u32>,
    background_rgb: Option<[u8; 3]>,
}

impl JsCallOptions {
    fn to_limits(&self) -> LimitsConfig {
        let mut cfg = LimitsConfig::default();
        if let Some(ref lim) = self.limits {
            if let Some(v) = lim.max_file_bytes {
                cfg.max_file_bytes = v;
            }
            if let Some(v) = lim.max_width {
                cfg.max_width = Some(v);
            }
            if let Some(v) = lim.max_height {
                cfg.max_height = Some(v);
            }
            if let Some(v) = lim.max_dim {
                cfg.max_dim = v;
            }
            if let Some(v) = lim.max_pixels {
                cfg.max_pixels = v;
            }
            if let Some(v) = lim.max_estimated_peak_bytes {
                cfg.max_estimated_peak_bytes = Some(v);
            }
        }
        if let Some(v) = self.max_file_bytes {
            cfg.max_file_bytes = v;
        }
        if let Some(v) = self.max_width {
            cfg.max_width = Some(v);
        }
        if let Some(v) = self.max_height {
            cfg.max_height = Some(v);
        }
        if let Some(v) = self.max_dim {
            cfg.max_dim = v;
        }
        if let Some(v) = self.max_pixels {
            cfg.max_pixels = v;
        }
        if let Some(v) = self.max_estimated_peak_bytes {
            cfg.max_estimated_peak_bytes = Some(v);
        }
        cfg
    }

    fn to_preflight_options(&self) -> PreflightOptions {
        PreflightOptions {
            expected_mime: self.expected_mime.clone(),
            filename: self.filename.clone(),
        }
    }

    fn to_clean_mode(&self) -> Result<CleanMode, JsValue> {
        match self.mode.as_deref() {
            None | Some("design_clean") | Some("designClean") => Ok(CleanMode::DesignClean),
            Some("ai_safe_export") | Some("aiSafeExport") => Ok(CleanMode::AiSafeExport),
            Some(other) => Err(make_wasm_err(
                "INVALID_OPTIONS",
                format!(
                    "unsupported mode '{}' (expected 'design_clean' or 'ai_safe_export')",
                    other
                ),
            )),
        }
    }

    fn to_raw_clean_options(&self) -> Result<RawCleanOptions, JsValue> {
        Ok(RawCleanOptions {
            mode: self.to_clean_mode()?,
            max_long_edge: self.max_long_edge,
            background_rgb: self.background_rgb.unwrap_or([255, 255, 255]),
        })
    }

    fn to_ai_safe_options(&self) -> AiSafeOptions {
        let edge = self.max_long_edge.filter(|&e| e > 0);
        AiSafeOptions {
            background_rgb: self.background_rgb.unwrap_or([255, 255, 255]),
            max_width: edge,
            max_height: edge,
        }
    }
}

fn make_wasm_err(code: &str, message: String) -> JsValue {
    let wasm_err = WasmError {
        code: code.to_string(),
        message,
    };
    wasm_err
        .serialize(&Serializer::json_compatible())
        .unwrap_or_else(|_| JsValue::from_str(&wasm_err.message))
}

fn to_js_value<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = Serializer::json_compatible();
    value
        .serialize(&serializer)
        .map_err(|e| make_wasm_err("SERIALIZE_ERROR", e.to_string()))
}

fn mvf_err_to_js(err: MvfError) -> JsValue {
    make_wasm_err(err.code(), err.to_string())
}

fn parse_js_options<T: DeserializeOwned + Default>(options: Option<JsValue>) -> Result<T, JsValue> {
    match options {
        None => Ok(T::default()),
        Some(val) if val.is_null() || val.is_undefined() => Ok(T::default()),
        Some(val) => serde_wasm_bindgen::from_value(val)
            .map_err(|e| make_wasm_err("INVALID_OPTIONS", format!("invalid options: {}", e))),
    }
}

/// Self-describing sanitized raw pixel buffer returned by `clean_raw_pixels`.
///
/// Call `take_pixels()` to move ownership of the pixel bytes into a standalone JS `Uint8Array`
/// and always call `.free()` in a `finally` block to release WASM linear memory promptly.
#[wasm_bindgen]
pub struct SanitizedPixels {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    stride: u32,
    channels: u8,
    alpha_mode: &'static str,
    color_space: &'static str,
    exif_applied: bool,
    report: InspectReport,
}

#[wasm_bindgen]
impl SanitizedPixels {
    #[wasm_bindgen(getter)]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[wasm_bindgen(getter)]
    pub fn stride(&self) -> u32 {
        self.stride
    }

    #[wasm_bindgen(getter)]
    pub fn channels(&self) -> u8 {
        self.channels
    }

    #[wasm_bindgen(getter)]
    pub fn alpha_mode(&self) -> String {
        self.alpha_mode.to_string()
    }

    #[wasm_bindgen(getter)]
    pub fn color_space(&self) -> String {
        self.color_space.to_string()
    }

    #[wasm_bindgen(getter)]
    pub fn exif_applied(&self) -> bool {
        self.exif_applied
    }

    /// Returns the full v1.2.0 three-phase inspection and sanitization report as a plain JS object.
    pub fn report(&self) -> Result<JsValue, JsValue> {
        to_js_value(&self.report)
    }

    /// Transfers the sanitized pixel bytes into an owned JS `Uint8Array` via `std::mem::take`
    /// so subsequent `WebAssembly.Memory.grow` calls can never detach a borrowed view.
    pub fn take_pixels(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pixels)
    }
}

/// Runs zero-decode Stage 0 preflight inspection without allocating any pixel buffer.
#[wasm_bindgen]
pub fn preflight(bytes: &[u8], options: Option<JsValue>) -> Result<JsValue, JsValue> {
    let opts: JsCallOptions = parse_js_options(options)?;
    let limits = opts.to_limits();
    let pf_opts = opts.to_preflight_options();
    let report = mvf_core::preflight(bytes, &limits, &pf_opts).map_err(mvf_err_to_js)?;
    to_js_value(&report)
}

/// Runs Stage 0 structural checks and Stage 1 pixel inspection without serializing
/// diagnostic RGB buffers into JSON.
#[wasm_bindgen]
pub fn inspect(bytes: &[u8], options: Option<JsValue>) -> Result<JsValue, JsValue> {
    let opts: JsCallOptions = parse_js_options(options)?;
    let limits = opts.to_limits();
    let pf_opts = opts.to_preflight_options();
    let inspect_opts = InspectOptions {
        include_xray_buffers: false,
    };
    let report = mvf_core::inspect_with_preflight(bytes, &limits, &inspect_opts, &pf_opts)
        .map_err(mvf_err_to_js)?;
    to_js_value(&report)
}

/// Runs Mode A (`design_clean`) and returns deterministic canonical PNG bytes.
#[wasm_bindgen]
pub fn design_clean(bytes: &[u8], options: Option<JsValue>) -> Result<Vec<u8>, JsValue> {
    let opts: JsCallOptions = parse_js_options(options)?;
    let limits = opts.to_limits();
    let output = mvf_core::design_clean(bytes, &limits).map_err(mvf_err_to_js)?;
    Ok(output.png_bytes)
}

/// Runs Mode B (`ai_safe_export`) and returns deterministic canonical RGB PNG bytes.
#[wasm_bindgen]
pub fn ai_safe_export(bytes: &[u8], options: Option<JsValue>) -> Result<Vec<u8>, JsValue> {
    let opts: JsCallOptions = parse_js_options(options)?;
    let limits = opts.to_limits();
    let ai_opts = opts.to_ai_safe_options();
    let output = mvf_core::ai_safe_export(bytes, &limits, &ai_opts).map_err(mvf_err_to_js)?;
    Ok(output.png_bytes)
}

/// Sanitizes an image directly to a self-describing raw sRGB pixel buffer without PNG encoding.
#[wasm_bindgen]
pub fn clean_raw_pixels(bytes: &[u8], options: Option<JsValue>) -> Result<SanitizedPixels, JsValue> {
    let opts: JsCallOptions = parse_js_options(options)?;
    let limits = opts.to_limits();
    let raw_opts = opts.to_raw_clean_options()?;
    let pf_opts = opts.to_preflight_options();
    let mut out = mvf_core::clean_raw_pixels(bytes, &limits, &raw_opts).map_err(mvf_err_to_js)?;

    if let Some(mismatch) = stage0::check_format_mismatch(out.report.structural.format, &pf_opts) {
        out.report.findings.insert(0, mismatch);
    }

    Ok(SanitizedPixels {
        pixels: out.pixels,
        width: out.width,
        height: out.height,
        stride: out.stride,
        channels: out.channels,
        alpha_mode: out.alpha_mode,
        color_space: out.color_space,
        exif_applied: out.exif_applied,
        report: out.report,
    })
}

/// Returns a deterministic 160x120 transparent PNG containing clearly visible hidden RGB artwork
/// stored inside `alpha == 0` pixels plus a semi-transparent border around a central emblem.
#[wasm_bindgen]
pub fn sample_hidden_alpha_png() -> Vec<u8> {
    const W: usize = 160;
    const H: usize = 120;
    let mut rgba = vec![0u8; W * H * 4];

    for y in 0..H {
        for x in 0..W {
            let off = (y * W + x) * 4;
            let in_emblem = (46..114).contains(&x) && (28..92).contains(&y);
            if in_emblem {
                let on_rim = x == 46 || x == 113 || y == 28 || y == 91;
                if on_rim {
                    // Semi-transparent anti-aliased edge
                    rgba[off] = 24;
                    rgba[off + 1] = 148;
                    rgba[off + 2] = 136;
                    rgba[off + 3] = 140;
                } else {
                    let dx = (x as i32 - 80).abs();
                    let dy = (y as i32 - 60).abs();
                    if dx + dy <= 18 {
                        // Crisp white inner diamond
                        rgba[off] = 248;
                        rgba[off + 1] = 250;
                        rgba[off + 2] = 252;
                        rgba[off + 3] = 255;
                    } else {
                        // Solid deep teal emblem body
                        rgba[off] = 15;
                        rgba[off + 1] = 118;
                        rgba[off + 2] = 110;
                        rgba[off + 3] = 255;
                    }
                }
            } else {
                // Hidden artwork stored in alpha == 0 pixels
                let in_top_bar = (8..18).contains(&y) && (16..144).contains(&x);
                if in_top_bar {
                    rgba[off] = 20;
                    rgba[off + 1] = 210;
                    rgba[off + 2] = 235;
                    rgba[off + 3] = 0;
                } else if ((x + y) / 10) % 2 == 0 {
                    rgba[off] = 235;
                    rgba[off + 1] = 35;
                    rgba[off + 2] = 115;
                    rgba[off + 3] = 0;
                } else {
                    rgba[off] = 245;
                    rgba[off + 1] = 170;
                    rgba[off + 2] = 20;
                    rgba[off + 3] = 0;
                }
            }
        }
    }

    let ihdr = make_ihdr(W as u32, H as u32, 8, 6);
    let idat = compress_unfiltered_rows(&rgba, W * 4, H);
    build_raw_png(&[(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &[])], &[])
}

/// Returns a deterministic synthetic baseline JPEG (160x96 raw, rotated to 96x160 by EXIF
/// Orientation = 6) with 256 trailing bytes appended after `FF D9`.
#[wasm_bindgen]
pub fn sample_rotated_exif_jpeg() -> Vec<u8> {
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&build_tiff_exif(6, false));
    let trailing = vec![0x5Au8; 256];
    build_minimal_jpeg(160, 96, &[(0xE1, &app1)], &trailing)
}

/// Decodes raw non-premultiplied RGB (with alpha stripped) via `mvf_core::inspect` and expands
/// each pixel to `(R, G, B, 255)` for direct `ImageData` rendering in the browser canvas.
#[wasm_bindgen]
pub fn reveal_raw_rgba(bytes: &[u8]) -> Result<Vec<u8>, JsValue> {
    let limits = LimitsConfig::default();
    let opts = InspectOptions {
        include_xray_buffers: true,
    };
    let report = mvf_core::inspect(bytes, &limits, &opts).map_err(mvf_err_to_js)?;
    let buffers = report
        .pixel_inspection
        .and_then(|pi| pi.buffers)
        .ok_or_else(|| {
            mvf_err_to_js(MvfError::DecodeError(
                "X-Ray raw RGB buffer unavailable".to_string(),
            ))
        })?;

    let pixel_count = (buffers.width as usize)
        .checked_mul(buffers.height as usize)
        .ok_or_else(|| {
            mvf_err_to_js(MvfError::DecodeError(
                "reveal buffer pixel count overflow".to_string(),
            ))
        })?;
    let expected_rgb_len = pixel_count.checked_mul(3).ok_or_else(|| {
        mvf_err_to_js(MvfError::DecodeError(
            "reveal buffer RGB length overflow".to_string(),
        ))
    })?;
    if buffers.raw_rgb_alpha_stripped.len() != expected_rgb_len {
        return Err(mvf_err_to_js(MvfError::DecodeError(
            "reveal buffer length mismatch".to_string(),
        )));
    }

    let rgba_len = pixel_count.checked_mul(4).ok_or_else(|| {
        mvf_err_to_js(MvfError::DecodeError(
            "reveal buffer RGBA length overflow".to_string(),
        ))
    })?;
    let mut rgba = Vec::with_capacity(rgba_len);
    for px in buffers.raw_rgb_alpha_stripped.chunks_exact(3) {
        rgba.push(px[0]);
        rgba.push(px[1]);
        rgba.push(px[2]);
        rgba.push(255);
    }

    Ok(rgba)
}
