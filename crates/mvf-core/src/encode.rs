use crc32fast::Hasher as Crc32Hasher;
use miniz_oxide::deflate::compress_to_vec_zlib;

use crate::stage0::PNG_SIGNATURE;
use crate::types::{MvfError, PhysInfo};

/// Fixed canonical IDAT chunk payload size (64 KiB).
const IDAT_CHUNK_SIZE: usize = 65_536;

/// Deterministic zlib compression level (pure-Rust single-threaded `miniz_oxide`).
const ZLIB_LEVEL: u8 = 6;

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

#[inline]
fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a = a as i32;
    let b = b as i32;
    let c = c as i32;
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Encodes 8-bit RGB (`has_alpha == false`, Color Type 2) or 8-bit RGBA (`has_alpha == true`,
/// Color Type 6) into a deterministic canonical PNG:
/// `IHDR -> (optional valid pHYs) -> fixed 64 KiB IDAT chunks -> IEND`.
///
/// Uses pure integer scanline filter selection (fixed tie-break order: None, Sub, Up, Average,
/// Paeth) and single-threaded `miniz_oxide::deflate::compress_to_vec_zlib(&filtered, 6)` so Linux
/// x86_64 and `wasm32-unknown-unknown` produce bit-exact identical bytes.
pub fn encode_canonical_png(
    pixels: &[u8],
    width: u32,
    height: u32,
    has_alpha: bool,
    phys: Option<PhysInfo>,
) -> Result<Vec<u8>, MvfError> {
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

    let filtered_len = stride
        .checked_add(1)
        .and_then(|r| r.checked_mul(h))
        .ok_or_else(|| MvfError::EncodeError("filtered scanline buffer overflow".to_string()))?;
    let mut filtered = Vec::with_capacity(filtered_len);

    // Reusable buffers for all 5 PNG filter candidates (zero per-row allocations).
    let mut cand_sub = vec![0u8; stride];
    let mut cand_up = vec![0u8; stride];
    let mut cand_avg = vec![0u8; stride];
    let mut cand_paeth = vec![0u8; stride];
    let zero_row = vec![0u8; stride];

    for y in 0..h {
        let cur = &pixels[y * stride..(y + 1) * stride];
        let prev = if y == 0 {
            &zero_row[..]
        } else {
            &pixels[(y - 1) * stride..y * stride]
        };

        let mut score_none: u64 = 0;
        let mut score_sub: u64 = 0;
        let mut score_up: u64 = 0;
        let mut score_avg: u64 = 0;
        let mut score_paeth: u64 = 0;

        for i in 0..stride {
            let x = cur[i];
            let a = if i >= bpp { cur[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };

            let f_none = x;
            let f_sub = x.wrapping_sub(a);
            let f_up = x.wrapping_sub(b);
            let f_avg = x.wrapping_sub(((a as u16 + b as u16) >> 1) as u8);
            let f_paeth = x.wrapping_sub(paeth_predictor(a, b, c));

            cand_sub[i] = f_sub;
            cand_up[i] = f_up;
            cand_avg[i] = f_avg;
            cand_paeth[i] = f_paeth;

            score_none += (f_none as i8 as i32).unsigned_abs() as u64;
            score_sub += (f_sub as i8 as i32).unsigned_abs() as u64;
            score_up += (f_up as i8 as i32).unsigned_abs() as u64;
            score_avg += (f_avg as i8 as i32).unsigned_abs() as u64;
            score_paeth += (f_paeth as i8 as i32).unsigned_abs() as u64;
        }

        // Strict `<` comparisons enforce fixed tie-break order: None(0), Sub(1), Up(2), Avg(3), Paeth(4).
        let mut best_filter: u8 = 0;
        let mut best_score = score_none;

        if score_sub < best_score {
            best_score = score_sub;
            best_filter = 1;
        }
        if score_up < best_score {
            best_score = score_up;
            best_filter = 2;
        }
        if score_avg < best_score {
            best_score = score_avg;
            best_filter = 3;
        }
        if score_paeth < best_score {
            best_filter = 4;
        }

        filtered.push(best_filter);
        match best_filter {
            0 => filtered.extend_from_slice(cur),
            1 => filtered.extend_from_slice(&cand_sub),
            2 => filtered.extend_from_slice(&cand_up),
            3 => filtered.extend_from_slice(&cand_avg),
            _ => filtered.extend_from_slice(&cand_paeth),
        }
    }

    let compressed = compress_to_vec_zlib(&filtered, ZLIB_LEVEL);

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
