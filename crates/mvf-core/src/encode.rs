use crc32fast::Hasher as Crc32Hasher;
use miniz_oxide::deflate::compress_to_vec_zlib;

use crate::stage0::PNG_SIGNATURE;
use crate::types::{MvfError, PhysInfo};

/// Fixed canonical IDAT chunk payload size (64 KiB).
const IDAT_CHUNK_SIZE: usize = 65_536;

/// Fast deterministic zlib compression level for `DesignClean` (`miniz_oxide` level 1 / BestSpeed).
const ZLIB_LEVEL_BALANCED: u8 = 1;

/// Deterministic PNG encoding profile separating balanced creator export from speed-first VLM export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeProfile {
    /// `DesignClean`: fast 2-filter `Sub` (1) vs `Up` (2) selection (deterministic tie-break: `Sub`)
    /// paired with `miniz_oxide::deflate::compress_to_vec_zlib(&filtered, 1)`.
    Balanced,
    /// `AiSafeExport`: single-pass direct-write `Sub` (1) filter with zero scratch copies
    /// paired with `fdeflate::compress_to_vec(&filtered)`.
    Fast,
}

/// Writes a single PNG chunk `[length: u32 BE][type: 4B][payload][crc32: u32 BE]`.
pub fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], payload: &[u8]) -> Result<(), MvfError> {
    let len = u32::try_from(payload.len())
        .map_err(|_| MvfError::EncodeError("PNG chunk payload exceeds u32".to_string()))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(payload);

    let mut hasher = Crc32Hasher::new();
    hasher.update(chunk_type);
    hasher.update(payload);
    out.extend_from_slice(&hasher.finalize().to_be_bytes());
    Ok(())
}

/// Encodes 8-bit RGB (`has_alpha == false`, Color Type 2) or 8-bit RGBA (`has_alpha == true`,
/// Color Type 6) into a deterministic canonical PNG using the default `EncodeProfile::Balanced`:
/// `IHDR -> (optional valid pHYs) -> fixed 64 KiB IDAT chunks -> IEND`.
pub fn encode_canonical_png(
    pixels: &[u8],
    width: u32,
    height: u32,
    has_alpha: bool,
    phys: Option<PhysInfo>,
) -> Result<Vec<u8>, MvfError> {
    encode_canonical_png_with_profile(pixels, width, height, has_alpha, phys, EncodeProfile::Balanced)
}

/// Encodes 8-bit RGB (`has_alpha == false`, Color Type 2) or 8-bit RGBA (`has_alpha == true`,
/// Color Type 6) into a deterministic canonical PNG with the requested [`EncodeProfile`]:
/// `IHDR -> (optional valid pHYs) -> fixed 64 KiB IDAT chunks -> IEND`.
///
/// Guarantees zero per-row heap allocations, zero `unsafe` code, and bit-exact determinism across
/// `x86_64` and `wasm32-unknown-unknown`.
pub fn encode_canonical_png_with_profile(
    pixels: &[u8],
    width: u32,
    height: u32,
    has_alpha: bool,
    phys: Option<PhysInfo>,
    profile: EncodeProfile,
) -> Result<Vec<u8>, MvfError> {
    if width == 0 || height == 0 {
        return Err(MvfError::EncodeError(
            "PNG width or height is zero".to_string(),
        ));
    }

    let bpp: usize = if has_alpha { 4 } else { 3 };
    let w = width as usize;
    let h = height as usize;
    let stride = w
        .checked_mul(bpp)
        .ok_or_else(|| MvfError::EncodeError("PNG stride overflow".to_string()))?;
    let expected_pixels_len = stride
        .checked_mul(h)
        .ok_or_else(|| MvfError::EncodeError("PNG pixel buffer size overflow".to_string()))?;

    if pixels.len() != expected_pixels_len {
        return Err(MvfError::EncodeError(format!(
            "pixel buffer length {} does not match {}x{}x{}",
            pixels.len(),
            width,
            height,
            bpp
        )));
    }

    let row_total = stride
        .checked_add(1)
        .ok_or_else(|| MvfError::EncodeError("filtered row size overflow".to_string()))?;
    let filtered_len = row_total
        .checked_mul(h)
        .ok_or_else(|| MvfError::EncodeError("filtered scanline buffer overflow".to_string()))?;

    let compressed = match profile {
        EncodeProfile::Fast => {
            // Single pre-allocated buffer; direct-write PNG Filter Type 1 (Sub) with zero scratch copies.
            let mut filtered = vec![0u8; filtered_len];
            for y in 0..h {
                let cur = &pixels[y * stride..(y + 1) * stride];
                let dst = &mut filtered[y * row_total..(y + 1) * row_total];
                dst[0] = 1; // PNG Filter Type 1: Sub
                dst[1..1 + bpp].copy_from_slice(&cur[..bpp]);
                let dst_tail = &mut dst[1 + bpp..];
                let cur_tail = &cur[bpp..];
                let cur_left = &cur[..stride - bpp];
                for ((d, &x), &a) in dst_tail
                    .iter_mut()
                    .zip(cur_tail.iter())
                    .zip(cur_left.iter())
                {
                    *d = x.wrapping_sub(a);
                }
            }
            fdeflate::compress_to_vec(&filtered)
        }
        EncodeProfile::Balanced => {
            // Pre-allocated filtered buffer + 2 reused scratch rows for Sub (1) vs Up (2).
            let mut filtered = Vec::with_capacity(filtered_len);
            let mut cand_sub = vec![0u8; stride];
            let mut cand_up = vec![0u8; stride];
            let zero_row = vec![0u8; stride];

            for y in 0..h {
                let cur = &pixels[y * stride..(y + 1) * stride];
                let prev = if y == 0 {
                    &zero_row[..]
                } else {
                    &pixels[(y - 1) * stride..y * stride]
                };

                let mut score_sub: u64 = 0;
                let mut score_up: u64 = 0;

                let (cur_head, cur_tail) = cur.split_at(bpp);
                let (prev_head, prev_tail) = prev.split_at(bpp);
                let (sub_head, sub_tail) = cand_sub.split_at_mut(bpp);
                let (up_head, up_tail) = cand_up.split_at_mut(bpp);

                for (((&x, &b), ds), du) in cur_head
                    .iter()
                    .zip(prev_head.iter())
                    .zip(sub_head.iter_mut())
                    .zip(up_head.iter_mut())
                {
                    let f_up = x.wrapping_sub(b);
                    *ds = x;
                    *du = f_up;
                    score_sub += (x as i8).unsigned_abs() as u64;
                    score_up += (f_up as i8).unsigned_abs() as u64;
                }

                let cur_left = &cur[..stride - bpp];
                for ((((&x, &a), &b), ds), du) in cur_tail
                    .iter()
                    .zip(cur_left.iter())
                    .zip(prev_tail.iter())
                    .zip(sub_tail.iter_mut())
                    .zip(up_tail.iter_mut())
                {
                    let f_sub = x.wrapping_sub(a);
                    let f_up = x.wrapping_sub(b);
                    *ds = f_sub;
                    *du = f_up;
                    score_sub += (f_sub as i8).unsigned_abs() as u64;
                    score_up += (f_up as i8).unsigned_abs() as u64;
                }

                // Deterministic tie-break: Sub (1) wins unless Up (2) has a strictly lower SAD score.
                if score_up < score_sub {
                    filtered.push(2);
                    filtered.extend_from_slice(&cand_up);
                } else {
                    filtered.push(1);
                    filtered.extend_from_slice(&cand_sub);
                }
            }
            compress_to_vec_zlib(&filtered, ZLIB_LEVEL_BALANCED)
        }
    };

    let mut out = Vec::with_capacity(compressed.len() + 128);
    out.extend_from_slice(&PNG_SIGNATURE);

    // 1. IHDR (13 bytes)
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth = 8
    ihdr[9] = if has_alpha { 6 } else { 2 }; // Color Type 6 (RGBA) or 2 (RGB)
    ihdr[10] = 0; // compression = deflate
    ihdr[11] = 0; // filter = adaptive
    ihdr[12] = 0; // interlace = none
    write_png_chunk(&mut out, b"IHDR", &ihdr)?;

    // 2. Optional valid pHYs (9 bytes — emitted ONLY by design_clean when input had valid pHYs)
    if let Some(p) = phys {
        let mut phys_buf = [0u8; 9];
        phys_buf[0..4].copy_from_slice(&p.ppu_x.to_be_bytes());
        phys_buf[4..8].copy_from_slice(&p.ppu_y.to_be_bytes());
        phys_buf[8] = p.unit;
        write_png_chunk(&mut out, b"pHYs", &phys_buf)?;
    }

    // 3. Fixed-size 64 KiB IDAT chunks
    if compressed.is_empty() {
        write_png_chunk(&mut out, b"IDAT", &[])?;
    } else {
        for chunk in compressed.chunks(IDAT_CHUNK_SIZE) {
            write_png_chunk(&mut out, b"IDAT", chunk)?;
        }
    }

    // 4. IEND (0 bytes)
    write_png_chunk(&mut out, b"IEND", &[])?;

    Ok(out)
}
