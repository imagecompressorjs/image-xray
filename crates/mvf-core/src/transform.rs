use crate::types::{AiSafeOptions, InspectOptions, PixelInspectionReport, XRayBuffers};

/// Bakes EXIF Orientation (`0x0112`, values `1..=8`) into upright pixel geometry.
/// Orientation 1 returns the original buffer with zero allocation/copy.
pub fn bake_exif_orientation(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    orientation: u8,
) -> (Vec<u8>, u32, u32) {
    if orientation <= 1 || orientation > 8 {
        return (rgba, width, height);
    }

    let w = width as usize;
    let h = height as usize;
    let (out_w, out_h) = match orientation {
        5 | 6 | 7 | 8 => (h, w),
        _ => (w, h),
    };
    let mut out = vec![0u8; out_w * out_h * 4];

    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = match orientation {
                2 => (w - 1 - x, y),         // Flip horizontal
                3 => (w - 1 - x, h - 1 - y), // Rotate 180
                4 => (x, h - 1 - y),         // Flip vertical
                5 => (y, x),                 // Transpose
                6 => (h - 1 - y, x),         // Rotate 90 CW
                7 => (h - 1 - y, w - 1 - x), // Transverse
                8 => (y, w - 1 - x),         // Rotate 270 CW / 90 CCW
                _ => (x, y),
            };
            let src = (y * w + x) * 4;
            let dst = (dy * out_w + dx) * 4;
            out[dst] = rgba[src];
            out[dst + 1] = rgba[src + 1];
            out[dst + 2] = rgba[src + 2];
            out[dst + 3] = rgba[src + 3];
        }
    }

    (out, out_w as u32, out_h as u32)
}

/// Exact integer alpha compositing onto a solid 8-bit background channel.
/// Strictly identity when `a == 255` and exact `bg` when `a == 0`.
#[inline]
pub const fn composite_channel(fg: u8, bg: u8, a: u8) -> u8 {
    if a == 255 {
        return fg;
    }
    if a == 0 {
        return bg;
    }
    let fg_u = fg as u32;
    let bg_u = bg as u32;
    let a_u = a as u32;
    ((fg_u * a_u + bg_u * (255 - a_u) + 127) / 255) as u8
}

/// Stage 1 pixel inspection: computes objective zero-alpha hidden RGB and semi-transparency metrics
/// and optionally renders Light Mode (#FFFFFF), Dark Mode (#000000), and Raw RGB diagnostic buffers.
pub fn compute_pixel_inspection(
    rgba: &[u8],
    width: u32,
    height: u32,
    opts: &InspectOptions,
) -> PixelInspectionReport {
    let mut zero_alpha_pixel_count: u64 = 0;
    let mut zero_alpha_non_uniform_rgb_count: u64 = 0;
    let mut semi_transparent_pixel_count: u64 = 0;

    let mut buffers = if opts.include_xray_buffers {
        let rgb_len = (width as usize) * (height as usize) * 3;
        Some(XRayBuffers {
            width,
            height,
            light_composite_rgb: vec![0u8; rgb_len],
            dark_composite_rgb: vec![0u8; rgb_len],
            raw_rgb_alpha_stripped: vec![0u8; rgb_len],
        })
    } else {
        None
    };

    for (idx, px) in rgba.chunks_exact(4).enumerate() {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let a = px[3];

        if a == 0 {
            zero_alpha_pixel_count += 1;
            if (r | g | b) != 0 {
                zero_alpha_non_uniform_rgb_count += 1;
            }
        } else if a < 255 {
            semi_transparent_pixel_count += 1;
        }

        if let Some(ref mut bufs) = buffers {
            let out_off = idx * 3;
            bufs.light_composite_rgb[out_off] = composite_channel(r, 255, a);
            bufs.light_composite_rgb[out_off + 1] = composite_channel(g, 255, a);
            bufs.light_composite_rgb[out_off + 2] = composite_channel(b, 255, a);

            bufs.dark_composite_rgb[out_off] = composite_channel(r, 0, a);
            bufs.dark_composite_rgb[out_off + 1] = composite_channel(g, 0, a);
            bufs.dark_composite_rgb[out_off + 2] = composite_channel(b, 0, a);

            bufs.raw_rgb_alpha_stripped[out_off] = r;
            bufs.raw_rgb_alpha_stripped[out_off + 1] = g;
            bufs.raw_rgb_alpha_stripped[out_off + 2] = b;
        }
    }

    let zero_alpha_non_uniform_rgb_pct = if zero_alpha_pixel_count > 0 {
        (zero_alpha_non_uniform_rgb_count as f64 / zero_alpha_pixel_count as f64) * 100.0
    } else {
        0.0
    };

    PixelInspectionReport {
        zero_alpha_pixel_count,
        zero_alpha_non_uniform_rgb_count,
        zero_alpha_non_uniform_rgb_pct,
        semi_transparent_pixel_count,
        has_semi_transparent: semi_transparent_pixel_count > 0,
        all_alpha_opaque: zero_alpha_pixel_count == 0 && semi_transparent_pixel_count == 0,
        buffers,
    }
}

/// Mode A (`design_clean`) Step A + Step B:
/// - Step A: Unconditionally scrub every `alpha == 0` pixel to `(0, 0, 0, 0)` and build `mask_0`.
///   Every `alpha > 0` pixel (opaque or semi-transparent) is strictly read-only thereafter.
/// - Step B Pass 1 (Chebyshev distance 1): Alpha-weighted rounded integer mean from `mask_0 == 1`
///   8-connected neighbors into `buf1` / `mask_1`.
/// - Step B Pass 2 (Chebyshev distance 2, Ping-Pong Separate Buffer): Read strictly from finished
///   `buf1` and `mask_1`, write into separate `buf2` using rounded unweighted integer mean of
///   8-connected Pass-1 neighbors. Guarantees exact horizontal and vertical flip symmetry.
/// - Pixels at Chebyshev distance >= 3 remain `(0, 0, 0, 0)`.
///
/// Returns `(pixel_bytes, has_alpha)` where `has_alpha == false` yields tightly packed 3-byte RGB
/// (Color Type 2) when every pixel has `alpha == 255`, else 4-byte RGBA (Color Type 6).
pub fn design_clean_scrub_and_bleed(rgba: &[u8], width: u32, height: u32) -> (Vec<u8>, bool) {
    let w = width as usize;
    let h = height as usize;
    let n = w * h;

    // Step A: Unconditional scrub of alpha == 0 pixels + binary visibility mask_0.
    let mut buf0 = vec![0u8; n * 4];
    let mut mask_0 = vec![0u8; n];
    let mut any_zero_alpha = false;
    let mut any_non_opaque = false;

    for idx in 0..n {
        let off = idx * 4;
        let a = rgba[off + 3];
        if a == 0 {
            any_zero_alpha = true;
            any_non_opaque = true;
            // buf0[off..off+4] remains [0, 0, 0, 0] and mask_0[idx] remains 0.
        } else {
            if a < 255 {
                any_non_opaque = true;
            }
            buf0[off] = rgba[off];
            buf0[off + 1] = rgba[off + 1];
            buf0[off + 2] = rgba[off + 2];
            buf0[off + 3] = a;
            mask_0[idx] = 1;
        }
    }

    // Fast path: fully opaque image -> pack directly to Color Type 2 RGB.
    if !any_non_opaque {
        let mut rgb = vec![0u8; n * 3];
        for (px, dst) in buf0.chunks_exact(4).zip(rgb.chunks_exact_mut(3)) {
            dst[0] = px[0];
            dst[1] = px[1];
            dst[2] = px[2];
        }
        return (rgb, false);
    }

    // Fast path: semi-transparent pixels exist, but zero alpha == 0 pixels exist -> no bleed needed.
    if !any_zero_alpha {
        return (buf0, true);
    }

    // Step B - Pass 1 (Distance 1): read strictly from buf0/mask_0, write to separate buf1/mask_1.
    let mut buf1 = buf0.clone();
    let mut mask_1 = vec![0u8; n];

    for y in 0..h {
        let y_min = y.saturating_sub(1);
        let y_max = (y + 1).min(h - 1);
        for x in 0..w {
            let p = y * w + x;
            if mask_0[p] != 0 {
                continue;
            }
            let x_min = x.saturating_sub(1);
            let x_max = (x + 1).min(w - 1);

            let mut sum_r: u32 = 0;
            let mut sum_g: u32 = 0;
            let mut sum_b: u32 = 0;
            let mut weight: u32 = 0;

            for ny in y_min..=y_max {
                let row_base = ny * w;
                for nx in x_min..=x_max {
                    if nx == x && ny == y {
                        continue;
                    }
                    let q = row_base + nx;
                    if mask_0[q] == 1 {
                        let q_off = q * 4;
                        let a_q = buf0[q_off + 3] as u32;
                        sum_r += (buf0[q_off] as u32) * a_q;
                        sum_g += (buf0[q_off + 1] as u32) * a_q;
                        sum_b += (buf0[q_off + 2] as u32) * a_q;
                        weight += a_q;
                    }
                }
            }

            if weight > 0 {
                let half = weight / 2;
                let p_off = p * 4;
                buf1[p_off] = ((sum_r + half) / weight) as u8;
                buf1[p_off + 1] = ((sum_g + half) / weight) as u8;
                buf1[p_off + 2] = ((sum_b + half) / weight) as u8;
                buf1[p_off + 3] = 0;
                mask_1[p] = 1;
            }
        }
    }

    // Step B - Pass 2 (Distance 2, Ping-Pong Separate Buffer):
    // Read strictly from finished buf1 and mask_1; write ONLY to separate buf2.
    let mut buf2 = buf1.clone();

    for y in 0..h {
        let y_min = y.saturating_sub(1);
        let y_max = (y + 1).min(h - 1);
        for x in 0..w {
            let p = y * w + x;
            if mask_0[p] != 0 || mask_1[p] != 0 {
                continue;
            }
            let x_min = x.saturating_sub(1);
            let x_max = (x + 1).min(w - 1);

            let mut sum_r: u32 = 0;
            let mut sum_g: u32 = 0;
            let mut sum_b: u32 = 0;
            let mut count: u32 = 0;

            for ny in y_min..=y_max {
                let row_base = ny * w;
                for nx in x_min..=x_max {
                    if nx == x && ny == y {
                        continue;
                    }
                    let q = row_base + nx;
                    if mask_1[q] == 1 {
                        let q_off = q * 4;
                        sum_r += buf1[q_off] as u32;
                        sum_g += buf1[q_off + 1] as u32;
                        sum_b += buf1[q_off + 2] as u32;
                        count += 1;
                    }
                }
            }

            if count > 0 {
                let half = count / 2;
                let p_off = p * 4;
                buf2[p_off] = ((sum_r + half) / count) as u8;
                buf2[p_off + 1] = ((sum_g + half) / count) as u8;
                buf2[p_off + 2] = ((sum_b + half) / count) as u8;
                buf2[p_off + 3] = 0;
            }
        }
    }

    (buf2, true)
}

/// Mode B (`ai_safe_export`): unconditionally flattens straight RGBA onto `opts.background_rgb`
/// into 3-channel opaque RGB, then optionally downscales via exact geometric integer box/area
/// averaging with strict short-circuit when `width <= max_w && height <= max_h`.
pub fn ai_safe_flatten_and_downscale(
    rgba: &[u8],
    width: u32,
    height: u32,
    opts: &AiSafeOptions,
) -> (Vec<u8>, u32, u32) {
    let w = width as usize;
    let h = height as usize;
    let bg = opts.background_rgb;

    let mut rgb = vec![0u8; w * h * 3];
    for (src, dst) in rgba.chunks_exact(4).zip(rgb.chunks_exact_mut(3)) {
        let a = src[3];
        dst[0] = composite_channel(src[0], bg[0], a);
        dst[1] = composite_channel(src[1], bg[1], a);
        dst[2] = composite_channel(src[2], bg[2], a);
    }

    let max_w = opts.max_width.unwrap_or(u32::MAX).max(1);
    let max_h = opts.max_height.unwrap_or(u32::MAX).max(1);

    // Strict Short-Circuit: zero resampling (exact no-op) if already within target bounds.
    if width <= max_w && height <= max_h {
        return (rgb, width, height);
    }

    let (dst_w, dst_h) = compute_fit_dimensions(width, height, max_w, max_h);
    if dst_w == width && dst_h == height {
        return (rgb, width, height);
    }

    let downscaled = downscale_rgb_exact_box(&rgb, width, height, dst_w, dst_h);
    (downscaled, dst_w, dst_h)
}

/// Computes proportional target dimensions fitting within `max_long_edge` (min 1 px per axis).
/// Returns `(src_w, src_h)` unchanged when `max_long_edge == 0` or `max(src_w, src_h) <= max_long_edge`.
pub fn compute_long_edge_dimensions(src_w: u32, src_h: u32, max_long_edge: u32) -> (u32, u32) {
    if max_long_edge == 0 || src_w.max(src_h) <= max_long_edge {
        return (src_w, src_h);
    }
    compute_fit_dimensions(src_w, src_h, max_long_edge, max_long_edge)
}

/// Computes aspect-preserving target dimensions fitting inside `(max_w, max_h)` in integer math.
pub fn compute_fit_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let sw = src_w as u64;
    let sh = src_h as u64;
    let mw = max_w as u64;
    let mh = max_h as u64;

    if sw * mh >= sh * mw {
        let dst_w = mw.min(sw);
        let dst_h = ((sh * dst_w + sw / 2) / sw).clamp(1, mh);
        (dst_w as u32, dst_h as u32)
    } else {
        let dst_h = mh.min(sh);
        let dst_w = ((sw * dst_h + sh / 2) / sh).clamp(1, mw);
        (dst_w as u32, dst_h as u32)
    }
}

/// Exact alpha-weighted geometric box/area averaging for straight 8-bit RGBA in pure integer
/// arithmetic (`u128` accumulation). Transparent (`alpha == 0`) pixels contribute zero color
/// weight, preventing dark or hidden-RGB fringes during resize.
/// Bit-exact identical across x86_64 and wasm32-unknown-unknown.
pub fn downscale_rgba_alpha_weighted_exact_box(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let sw = src_w as u64;
    let sh = src_h as u64;
    let dw = dst_w as u64;
    let dh = dst_h as u64;

    let total_area: u128 = (sw as u128) * (sh as u128);
    let half_area: u128 = total_area / 2;

    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];

    for dy in 0..dh {
        let y0 = dy * sh;
        let y1 = (dy + 1) * sh;
        let sy_first = y0 / dh;
        let sy_last = (y1 - 1) / dh;

        for dx in 0..dw {
            let x0 = dx * sw;
            let x1 = (dx + 1) * sw;
            let sx_first = x0 / dw;
            let sx_last = (x1 - 1) / dw;

            let mut sum_ra: u128 = 0;
            let mut sum_ga: u128 = 0;
            let mut sum_ba: u128 = 0;
            let mut sum_a: u128 = 0;

            for sy in sy_first..=sy_last {
                let sy0 = sy * dh;
                let sy1 = (sy + 1) * dh;
                let wy = (y1.min(sy1) - y0.max(sy0)) as u128;
                let row_base = (sy as usize) * (src_w as usize);

                for sx in sx_first..=sx_last {
                    let sx0 = sx * dw;
                    let sx1 = (sx + 1) * dw;
                    let wx = (x1.min(sx1) - x0.max(sx0)) as u128;
                    let weight = wy * wx;

                    let s_off = (row_base + sx as usize) * 4;
                    let a = src[s_off + 3] as u128;
                    if a > 0 {
                        let aw = a * weight;
                        sum_ra += (src[s_off] as u128) * aw;
                        sum_ga += (src[s_off + 1] as u128) * aw;
                        sum_ba += (src[s_off + 2] as u128) * aw;
                        sum_a += aw;
                    }
                }
            }

            let d_off = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            let out_a = ((sum_a + half_area) / total_area).min(255) as u8;
            if out_a == 0 || sum_a == 0 {
                // Remains [0, 0, 0, 0] for Step B 2-px edge bleed at final resolution.
                continue;
            }
            let half_aw = sum_a / 2;
            out[d_off] = ((sum_ra + half_aw) / sum_a).min(255) as u8;
            out[d_off + 1] = ((sum_ga + half_aw) / sum_a).min(255) as u8;
            out[d_off + 2] = ((sum_ba + half_aw) / sum_a).min(255) as u8;
            out[d_off + 3] = out_a;
        }
    }

    out
}

/// Exact geometric box/area averaging in pure integer arithmetic (`u128` accumulation).
/// Bit-exact identical across x86_64 and wasm32-unknown-unknown.
pub fn downscale_rgb_exact_box(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let sw = src_w as u64;
    let sh = src_h as u64;
    let dw = dst_w as u64;
    let dh = dst_h as u64;

    let total_area: u128 = (sw as u128) * (sh as u128);
    let half_area: u128 = total_area / 2;

    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 3];

    for dy in 0..dh {
        let y0 = dy * sh;
        let y1 = (dy + 1) * sh;
        let sy_first = y0 / dh;
        let sy_last = (y1 - 1) / dh;

        for dx in 0..dw {
            let x0 = dx * sw;
            let x1 = (dx + 1) * sw;
            let sx_first = x0 / dw;
            let sx_last = (x1 - 1) / dw;

            let mut sum_r: u128 = 0;
            let mut sum_g: u128 = 0;
            let mut sum_b: u128 = 0;

            for sy in sy_first..=sy_last {
                let sy0 = sy * dh;
                let sy1 = (sy + 1) * dh;
                let wy = (y1.min(sy1) - y0.max(sy0)) as u128;
                let row_base = (sy as usize) * (src_w as usize);

                for sx in sx_first..=sx_last {
                    let sx0 = sx * dw;
                    let sx1 = (sx + 1) * dw;
                    let wx = (x1.min(sx1) - x0.max(sx0)) as u128;
                    let weight = wy * wx;

                    let s_off = (row_base + sx as usize) * 3;
                    sum_r += (src[s_off] as u128) * weight;
                    sum_g += (src[s_off + 1] as u128) * weight;
                    sum_b += (src[s_off + 2] as u128) * weight;
                }
            }

            let d_off = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 3;
            out[d_off] = ((sum_r + half_area) / total_area) as u8;
            out[d_off + 1] = ((sum_g + half_area) / total_area) as u8;
            out[d_off + 2] = ((sum_b + half_area) / total_area) as u8;
        }
    }

    out
}
