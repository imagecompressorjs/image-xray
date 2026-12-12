use crate::types::{AiSafeOptions, InspectOptions, PixelInspectionReport, XRayBuffers};

/// Bakes EXIF Orientation (`0x0112`, values `1..=8`) into upright pixel geometry.
/// Orientation 1 returns the original buffer with zero allocation/copy.
pub fn bake_exif_orientation(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    orientation: u8,
) -> (Vec<u8>, u32, u32) {
    if orientation <= 1 || orientation > 8 || width == 0 || height == 0 {
        return (rgba, width, height);
    }

    let w = width as usize;
    let h = height as usize;
    let (out_w, out_h) = match orientation {
        5 | 6 | 7 | 8 => (h, w),
        _ => (w, h),
    };
    let row_bytes = w * 4;
    let mut out = vec![0u8; out_w * out_h * 4];

    match orientation {
        2 => {
            // Flip horizontal
            for (src_row, dst_row) in rgba
                .chunks_exact(row_bytes)
                .zip(out.chunks_exact_mut(row_bytes))
            {
                for (src_px, dst_px) in src_row
                    .chunks_exact(4)
                    .zip(dst_row.chunks_exact_mut(4).rev())
                {
                    dst_px.copy_from_slice(src_px);
                }
            }
        }
        3 => {
            // Rotate 180
            for (src_px, dst_px) in rgba
                .chunks_exact(4)
                .zip(out.chunks_exact_mut(4).rev())
            {
                dst_px.copy_from_slice(src_px);
            }
        }
        4 => {
            // Flip vertical
            for (src_row, dst_row) in rgba
                .chunks_exact(row_bytes)
                .zip(out.chunks_exact_mut(row_bytes).rev())
            {
                dst_row.copy_from_slice(src_row);
            }
        }
        5 => {
            // Transpose: (x, y) -> (y, x)
            for (y, src_row) in rgba.chunks_exact(row_bytes).enumerate() {
                for (x, src_px) in src_row.chunks_exact(4).enumerate() {
                    let dst = (x * out_w + y) * 4;
                    out[dst..dst + 4].copy_from_slice(src_px);
                }
            }
        }
        6 => {
            // Rotate 90 CW: (x, y) -> (h - 1 - y, x)
            for (y, src_row) in rgba.chunks_exact(row_bytes).enumerate() {
                let dx = h - 1 - y;
                for (x, src_px) in src_row.chunks_exact(4).enumerate() {
                    let dst = (x * out_w + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(src_px);
                }
            }
        }
        7 => {
            // Transverse: (x, y) -> (h - 1 - y, w - 1 - x)
            for (y, src_row) in rgba.chunks_exact(row_bytes).enumerate() {
                let dx = h - 1 - y;
                for (x, src_px) in src_row.chunks_exact(4).enumerate() {
                    let dy = w - 1 - x;
                    let dst = (dy * out_w + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(src_px);
                }
            }
        }
        8 => {
            // Rotate 270 CW / 90 CCW: (x, y) -> (y, w - 1 - x)
            for (y, src_row) in rgba.chunks_exact(row_bytes).enumerate() {
                for (x, src_px) in src_row.chunks_exact(4).enumerate() {
                    let dy = w - 1 - x;
                    let dst = (dy * out_w + y) * 4;
                    out[dst..dst + 4].copy_from_slice(src_px);
                }
            }
        }
        _ => unreachable!(),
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

    let buffers = if opts.include_xray_buffers {
        let rgb_len = (width as usize) * (height as usize) * 3;
        let mut light = vec![0u8; rgb_len];
        let mut dark = vec![0u8; rgb_len];
        let mut raw = vec![0u8; rgb_len];

        for (((px, l_dst), d_dst), r_dst) in rgba
            .chunks_exact(4)
            .zip(light.chunks_exact_mut(3))
            .zip(dark.chunks_exact_mut(3))
            .zip(raw.chunks_exact_mut(3))
        {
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

            l_dst[0] = composite_channel(r, 255, a);
            l_dst[1] = composite_channel(g, 255, a);
            l_dst[2] = composite_channel(b, 255, a);

            d_dst[0] = composite_channel(r, 0, a);
            d_dst[1] = composite_channel(g, 0, a);
            d_dst[2] = composite_channel(b, 0, a);

            r_dst[0] = r;
            r_dst[1] = g;
            r_dst[2] = b;
        }

        Some(XRayBuffers {
            width,
            height,
            light_composite_rgb: light,
            dark_composite_rgb: dark,
            raw_rgb_alpha_stripped: raw,
        })
    } else {
        for px in rgba.chunks_exact(4) {
            let a = px[3];
            if a == 0 {
                zero_alpha_pixel_count += 1;
                if (px[0] | px[1] | px[2]) != 0 {
                    zero_alpha_non_uniform_rgb_count += 1;
                }
            } else if a < 255 {
                semi_transparent_pixel_count += 1;
            }
        }
        None
    };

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

#[inline(always)]
fn accum_pass1_neighbor(
    row_buf: &[u8],
    row_m0: &[u8],
    nx: usize,
    sum_r: &mut u32,
    sum_g: &mut u32,
    sum_b: &mut u32,
    weight: &mut u32,
) {
    if row_m0[nx] == 1 {
        let off = nx * 4;
        let px = &row_buf[off..off + 4];
        let a = px[3] as u32;
        *sum_r += (px[0] as u32) * a;
        *sum_g += (px[1] as u32) * a;
        *sum_b += (px[2] as u32) * a;
        *weight += a;
    }
}

#[inline(always)]
fn write_pass1_pixel(
    dst_row: &mut [u8],
    m1_row: &mut [u8],
    x: usize,
    sum_r: u32,
    sum_g: u32,
    sum_b: u32,
    weight: u32,
    any_p1: &mut bool,
    any_unfilled: &mut bool,
) {
    if weight > 0 {
        let half = weight / 2;
        let off = x * 4;
        dst_row[off] = ((sum_r + half) / weight) as u8;
        dst_row[off + 1] = ((sum_g + half) / weight) as u8;
        dst_row[off + 2] = ((sum_b + half) / weight) as u8;
        dst_row[off + 3] = 0;
        m1_row[x] = 1;
        *any_p1 = true;
    } else {
        *any_unfilled = true;
    }
}

#[inline(always)]
fn accum_pass2_neighbor(
    row_buf: &[u8],
    row_m1: &[u8],
    nx: usize,
    sum_r: &mut u32,
    sum_g: &mut u32,
    sum_b: &mut u32,
    count: &mut u32,
) {
    if row_m1[nx] == 1 {
        let off = nx * 4;
        let px = &row_buf[off..off + 4];
        *sum_r += px[0] as u32;
        *sum_g += px[1] as u32;
        *sum_b += px[2] as u32;
        *count += 1;
    }
}

#[inline(always)]
fn write_pass2_pixel(
    dst_row: &mut [u8],
    x: usize,
    sum_r: u32,
    sum_g: u32,
    sum_b: u32,
    count: u32,
) {
    if count > 0 {
        let half = count / 2;
        let off = x * 4;
        dst_row[off] = ((sum_r + half) / count) as u8;
        dst_row[off + 1] = ((sum_g + half) / count) as u8;
        dst_row[off + 2] = ((sum_b + half) / count) as u8;
        dst_row[off + 3] = 0;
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
    if n == 0 {
        return (Vec::new(), false);
    }
    let total_rgba_bytes = n * 4;
    let rgba = &rgba[..total_rgba_bytes];

    // Fast linear pre-scan to unlock zero-work fast paths without allocating bleed buffers.
    let mut zero_alpha_pixel_count: usize = 0;
    let mut any_semi_transparent = false;
    for px in rgba.chunks_exact(4) {
        let a = px[3];
        if a == 0 {
            zero_alpha_pixel_count += 1;
        } else if a < 255 {
            any_semi_transparent = true;
        }
    }

    // Fast path 1: fully opaque image -> pack directly to Color Type 2 RGB (zero bleed allocation).
    if zero_alpha_pixel_count == 0 && !any_semi_transparent {
        let mut rgb = vec![0u8; n * 3];
        for (px, dst) in rgba.chunks_exact(4).zip(rgb.chunks_exact_mut(3)) {
            dst[0] = px[0];
            dst[1] = px[1];
            dst[2] = px[2];
        }
        return (rgb, false);
    }

    // Fast path 2: semi-transparent pixels exist, but zero alpha == 0 pixels exist -> no bleed needed.
    if zero_alpha_pixel_count == 0 {
        return (rgba.to_vec(), true);
    }

    // Fast path 3: all pixels have alpha == 0 (zero visible source pixels) -> linear zero scrub, skip Step B.
    if zero_alpha_pixel_count == n {
        let mut out = vec![0u8; total_rgba_bytes];
        for px in out.chunks_exact_mut(4) {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
        }
        return (out, true);
    }

    // Step A: Unconditional scrub of alpha == 0 pixels + binary visibility mask_0 + row activity flags.
    let row_bytes = w * 4;
    let mut buf0 = vec![0u8; total_rgba_bytes];
    let mut mask_0 = vec![0u8; n];
    let mut row_has_alpha = vec![false; h];
    let mut row_has_zero = vec![false; h];

    for (y, ((src_row, dst_row), m0_row)) in rgba
        .chunks_exact(row_bytes)
        .zip(buf0.chunks_exact_mut(row_bytes))
        .zip(mask_0.chunks_exact_mut(w))
        .enumerate()
    {
        let mut has_alpha = false;
        let mut has_zero = false;
        for ((src_px, dst_px), m0) in src_row
            .chunks_exact(4)
            .zip(dst_row.chunks_exact_mut(4))
            .zip(m0_row.iter_mut())
        {
            let a = src_px[3];
            if a == 0 {
                has_zero = true;
                // dst_px remains [0, 0, 0, 0] and *m0 remains 0.
            } else {
                has_alpha = true;
                dst_px[0] = src_px[0];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[2];
                dst_px[3] = a;
                *m0 = 1;
            }
        }
        row_has_alpha[y] = has_alpha;
        row_has_zero[y] = has_zero;
    }

    // Step B - Pass 1 (Distance 1): read strictly from buf0/mask_0, write to separate buf1/mask_1.
    let mut buf1 = vec![0u8; total_rgba_bytes];
    let mut mask_1 = vec![0u8; n];
    let mut row_has_p1 = vec![false; h];
    let mut row_has_unfilled = vec![false; h];
    let mut any_p1_global = false;
    let mut any_unfilled_global = false;

    for y in 0..h {
        let row_byte_start = y * row_bytes;
        let row_byte_end = row_byte_start + row_bytes;
        let curr_buf0 = &buf0[row_byte_start..row_byte_end];
        let dst_row = &mut buf1[row_byte_start..row_byte_end];
        dst_row.copy_from_slice(curr_buf0);

        let has_prev = y > 0;
        let has_next = y + 1 < h;
        let neighbor_has_alpha = row_has_alpha[y]
            || (has_prev && row_has_alpha[y - 1])
            || (has_next && row_has_alpha[y + 1]);

        if !row_has_zero[y] || !neighbor_has_alpha {
            if row_has_zero[y] {
                row_has_unfilled[y] = true;
                any_unfilled_global = true;
            }
            continue;
        }

        let curr_m0 = &mask_0[y * w..(y + 1) * w];
        let m1_row = &mut mask_1[y * w..(y + 1) * w];
        let prev = if has_prev {
            Some((
                &buf0[(y - 1) * row_bytes..row_byte_start],
                &mask_0[(y - 1) * w..y * w],
            ))
        } else {
            None
        };
        let next = if has_next {
            Some((
                &buf0[row_byte_end..row_byte_end + row_bytes],
                &mask_0[(y + 1) * w..(y + 2) * w],
            ))
        } else {
            None
        };

        let mut any_p1 = false;
        let mut any_unfilled = false;

        // Left boundary pixel: x == 0
        if curr_m0[0] == 0 {
            let mut sum_r = 0u32;
            let mut sum_g = 0u32;
            let mut sum_b = 0u32;
            let mut weight = 0u32;
            if let Some((pb, pm)) = prev {
                accum_pass1_neighbor(pb, pm, 0, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                if w > 1 {
                    accum_pass1_neighbor(pb, pm, 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                }
            }
            if w > 1 {
                accum_pass1_neighbor(
                    curr_buf0,
                    curr_m0,
                    1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut weight,
                );
            }
            if let Some((nb, nm)) = next {
                accum_pass1_neighbor(nb, nm, 0, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                if w > 1 {
                    accum_pass1_neighbor(nb, nm, 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                }
            }
            write_pass1_pixel(
                dst_row,
                m1_row,
                0,
                sum_r,
                sum_g,
                sum_b,
                weight,
                &mut any_p1,
                &mut any_unfilled,
            );
        }

        // Interior pixels: 1..(w - 1) with no horizontal bounds checks
        if w > 2 {
            for x in 1..(w - 1) {
                if curr_m0[x] != 0 {
                    continue;
                }
                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let mut weight = 0u32;
                if let Some((pb, pm)) = prev {
                    accum_pass1_neighbor(pb, pm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                    accum_pass1_neighbor(pb, pm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                    accum_pass1_neighbor(pb, pm, x + 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                }
                accum_pass1_neighbor(
                    curr_buf0,
                    curr_m0,
                    x - 1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut weight,
                );
                accum_pass1_neighbor(
                    curr_buf0,
                    curr_m0,
                    x + 1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut weight,
                );
                if let Some((nb, nm)) = next {
                    accum_pass1_neighbor(nb, nm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                    accum_pass1_neighbor(nb, nm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                    accum_pass1_neighbor(nb, nm, x + 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                }
                write_pass1_pixel(
                    dst_row,
                    m1_row,
                    x,
                    sum_r,
                    sum_g,
                    sum_b,
                    weight,
                    &mut any_p1,
                    &mut any_unfilled,
                );
            }
        }

        // Right boundary pixel: x == w - 1 (when w > 1)
        if w > 1 {
            let x = w - 1;
            if curr_m0[x] == 0 {
                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let mut weight = 0u32;
                if let Some((pb, pm)) = prev {
                    accum_pass1_neighbor(pb, pm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                    accum_pass1_neighbor(pb, pm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                }
                accum_pass1_neighbor(
                    curr_buf0,
                    curr_m0,
                    x - 1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut weight,
                );
                if let Some((nb, nm)) = next {
                    accum_pass1_neighbor(nb, nm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                    accum_pass1_neighbor(nb, nm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut weight);
                }
                write_pass1_pixel(
                    dst_row,
                    m1_row,
                    x,
                    sum_r,
                    sum_g,
                    sum_b,
                    weight,
                    &mut any_p1,
                    &mut any_unfilled,
                );
            }
        }

        row_has_p1[y] = any_p1;
        row_has_unfilled[y] = any_unfilled;
        if any_p1 {
            any_p1_global = true;
        }
        if any_unfilled {
            any_unfilled_global = true;
        }
    }

    // If Pass 1 left zero unfilled pixels (or zero Pass-1 donors exist), Pass 2 is an exact no-op.
    if !any_p1_global || !any_unfilled_global {
        return (buf1, true);
    }

    // Step B - Pass 2 (Distance 2, Ping-Pong Separate Buffer):
    // Read strictly from finished buf1 and mask_1; write ONLY to separate buf2.
    let mut buf2 = vec![0u8; total_rgba_bytes];

    for y in 0..h {
        let row_byte_start = y * row_bytes;
        let row_byte_end = row_byte_start + row_bytes;
        let curr_buf1 = &buf1[row_byte_start..row_byte_end];
        let dst_row = &mut buf2[row_byte_start..row_byte_end];
        dst_row.copy_from_slice(curr_buf1);

        let has_prev = y > 0;
        let has_next = y + 1 < h;
        let neighbor_has_p1 = row_has_p1[y]
            || (has_prev && row_has_p1[y - 1])
            || (has_next && row_has_p1[y + 1]);

        if !row_has_unfilled[y] || !neighbor_has_p1 {
            continue;
        }

        let curr_m0 = &mask_0[y * w..(y + 1) * w];
        let curr_m1 = &mask_1[y * w..(y + 1) * w];
        let prev = if has_prev {
            Some((
                &buf1[(y - 1) * row_bytes..row_byte_start],
                &mask_1[(y - 1) * w..y * w],
            ))
        } else {
            None
        };
        let next = if has_next {
            Some((
                &buf1[row_byte_end..row_byte_end + row_bytes],
                &mask_1[(y + 1) * w..(y + 2) * w],
            ))
        } else {
            None
        };

        // Left boundary pixel: x == 0
        if curr_m0[0] == 0 && curr_m1[0] == 0 {
            let mut sum_r = 0u32;
            let mut sum_g = 0u32;
            let mut sum_b = 0u32;
            let mut count = 0u32;
            if let Some((pb, pm)) = prev {
                accum_pass2_neighbor(pb, pm, 0, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                if w > 1 {
                    accum_pass2_neighbor(pb, pm, 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                }
            }
            if w > 1 {
                accum_pass2_neighbor(
                    curr_buf1,
                    curr_m1,
                    1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut count,
                );
            }
            if let Some((nb, nm)) = next {
                accum_pass2_neighbor(nb, nm, 0, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                if w > 1 {
                    accum_pass2_neighbor(nb, nm, 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                }
            }
            write_pass2_pixel(dst_row, 0, sum_r, sum_g, sum_b, count);
        }

        // Interior pixels: 1..(w - 1) with no horizontal bounds checks
        if w > 2 {
            for x in 1..(w - 1) {
                if curr_m0[x] != 0 || curr_m1[x] != 0 {
                    continue;
                }
                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let mut count = 0u32;
                if let Some((pb, pm)) = prev {
                    accum_pass2_neighbor(pb, pm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                    accum_pass2_neighbor(pb, pm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                    accum_pass2_neighbor(pb, pm, x + 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                }
                accum_pass2_neighbor(
                    curr_buf1,
                    curr_m1,
                    x - 1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut count,
                );
                accum_pass2_neighbor(
                    curr_buf1,
                    curr_m1,
                    x + 1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut count,
                );
                if let Some((nb, nm)) = next {
                    accum_pass2_neighbor(nb, nm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                    accum_pass2_neighbor(nb, nm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                    accum_pass2_neighbor(nb, nm, x + 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                }
                write_pass2_pixel(dst_row, x, sum_r, sum_g, sum_b, count);
            }
        }

        // Right boundary pixel: x == w - 1 (when w > 1)
        if w > 1 {
            let x = w - 1;
            if curr_m0[x] == 0 && curr_m1[x] == 0 {
                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let mut count = 0u32;
                if let Some((pb, pm)) = prev {
                    accum_pass2_neighbor(pb, pm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                    accum_pass2_neighbor(pb, pm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                }
                accum_pass2_neighbor(
                    curr_buf1,
                    curr_m1,
                    x - 1,
                    &mut sum_r,
                    &mut sum_g,
                    &mut sum_b,
                    &mut count,
                );
                if let Some((nb, nm)) = next {
                    accum_pass2_neighbor(nb, nm, x - 1, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                    accum_pass2_neighbor(nb, nm, x, &mut sum_r, &mut sum_g, &mut sum_b, &mut count);
                }
                write_pass2_pixel(dst_row, x, sum_r, sum_g, sum_b, count);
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
    let bg0 = bg[0] as u32;
    let bg1 = bg[1] as u32;
    let bg2 = bg[2] as u32;

    let mut rgb = vec![0u8; w * h * 3];
    for (src, dst) in rgba.chunks_exact(4).zip(rgb.chunks_exact_mut(3)) {
        let a = src[3];
        if a == 255 {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2] = src[2];
        } else if a == 0 {
            dst[0] = bg[0];
            dst[1] = bg[1];
            dst[2] = bg[2];
        } else {
            let a_u = a as u32;
            let inv_a = 255 - a_u;
            dst[0] = ((src[0] as u32 * a_u + bg0 * inv_a + 127) / 255) as u8;
            dst[1] = ((src[1] as u32 * a_u + bg1 * inv_a + 127) / 255) as u8;
            dst[2] = ((src[2] as u32 * a_u + bg2 * inv_a + 127) / 255) as u8;
        }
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
