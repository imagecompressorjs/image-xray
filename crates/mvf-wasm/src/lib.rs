#![forbid(unsafe_code)]

//! Single-threaded WebAssembly bindings for `mvf-core`.
//!
//! All JS objects and structured errors are serialized via
//! `serde_wasm_bindgen::Serializer::json_compatible()` so JavaScript receives plain objects
//! and `null` values instead of `Map` or `undefined`.

use mvf_core::synthetic::{
    build_minimal_jpeg, build_raw_png, build_tiff_exif, compress_unfiltered_rows, make_ihdr,
};
use mvf_core::{AiSafeOptions, InspectOptions, LimitsConfig, MvfError};
use serde::Serialize;
use serde_wasm_bindgen::Serializer;
use wasm_bindgen::prelude::*;

/// Structured error returned to JavaScript for all Stage 0 guard rejections, HDR fail-closed
/// gates, and container or pixel decode errors.
#[derive(Debug, Clone, Serialize)]
struct WasmError {
    code: String,
    message: String,
}

fn to_js_value<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = Serializer::json_compatible();
    value.serialize(&serializer).map_err(|e| {
        let fallback = WasmError {
            code: "SERIALIZE_ERROR".to_string(),
            message: e.to_string(),
        };
        fallback
            .serialize(&Serializer::json_compatible())
            .unwrap_or_else(|_| JsValue::from_str(&fallback.message))
    })
}

fn mvf_err_to_js(err: MvfError) -> JsValue {
    let wasm_err = WasmError {
        code: err.reason_code().to_string(),
        message: err.to_string(),
    };
    wasm_err
        .serialize(&Serializer::json_compatible())
        .unwrap_or_else(|_| JsValue::from_str(&wasm_err.message))
}

/// Runs Stage 0 container forensics and Module 2 pixel X-Ray metrics without serializing
/// diagnostic pixel buffers into JSON.
#[wasm_bindgen]
pub fn inspect(bytes: &[u8]) -> Result<JsValue, JsValue> {
    let limits = LimitsConfig::default();
    let opts = InspectOptions {
        include_xray_buffers: false,
    };
    let report = mvf_core::inspect(bytes, &limits, &opts).map_err(mvf_err_to_js)?;
    to_js_value(&report)
}

/// Runs Mode A (`design_clean`) with default limits and returns canonical PNG bytes.
#[wasm_bindgen]
pub fn design_clean(bytes: &[u8]) -> Result<Vec<u8>, JsValue> {
    let limits = LimitsConfig::default();
    let output = mvf_core::design_clean(bytes, &limits).map_err(mvf_err_to_js)?;
    Ok(output.png_bytes)
}

/// Runs Mode B (`ai_safe_export`) with default limits and options (solid `#FFFFFF` flatten,
/// no forced downscale) and returns canonical RGB PNG bytes.
#[wasm_bindgen]
pub fn ai_safe_export(bytes: &[u8]) -> Result<Vec<u8>, JsValue> {
    let limits = LimitsConfig::default();
    let opts = AiSafeOptions::default();
    let output = mvf_core::ai_safe_export(bytes, &limits, &opts).map_err(mvf_err_to_js)?;
    Ok(output.png_bytes)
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
    let buffers = report.xray.buffers.ok_or_else(|| {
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
