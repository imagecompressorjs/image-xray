//! Deterministic in-memory adversarial & edge-case image corpus generator.
//! Zero OS calls, zero randomness — safe for `wasm32-unknown-unknown` and unit/stress suites.

use miniz_oxide::deflate::compress_to_vec_zlib;

use crate::encode::write_png_chunk;
use crate::stage0::PNG_SIGNATURE;

/// Named synthetic test artifact emitted by `generate_corpus()`.
#[derive(Debug, Clone)]
pub struct SyntheticCase {
    pub filename: &'static str,
    pub bytes: Vec<u8>,
}

/// Helper: constructs a PNG from raw chunk specifications `(type, payload)` plus optional trailing bytes.
pub fn build_raw_png(chunks: &[(&[u8; 4], &[u8])], trailing: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&PNG_SIGNATURE);
    for &(ctype, payload) in chunks {
        let _ = write_png_chunk(&mut out, ctype, payload);
    }
    out.extend_from_slice(trailing);
    out
}

/// Helper: builds a 13-byte IHDR payload.
pub fn make_ihdr(width: u32, height: u32, bit_depth: u8, color_type: u8) -> [u8; 13] {
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = bit_depth;
    ihdr[9] = color_type;
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    ihdr
}

/// Helper: prepends filter byte `0` (None) to each row and compresses with zlib level 6.
pub fn compress_unfiltered_rows(rows: &[u8], row_bytes: usize, height: usize) -> Vec<u8> {
    let mut raw = Vec::with_capacity((row_bytes + 1) * height);
    for y in 0..height {
        raw.push(0);
        raw.extend_from_slice(&rows[y * row_bytes..(y + 1) * row_bytes]);
    }
    compress_to_vec_zlib(&raw, 6)
}

/// Builds a valid minimal ICC v2.1 RGB Matrix-TRC Display profile (`mntr`, `RGB `, `XYZ `).
/// When `adobe_rgb` is true, uses Adobe RGB (1998) D50 primaries (non-sRGB); otherwise sRGB D50 primaries.
/// When `embed_cicp` is `Some([p, t, m, r])`, embeds an ICC v4 `cicp` tag.
pub fn build_synthetic_icc_profile(adobe_rgb: bool, embed_cicp: Option<[u8; 4]>) -> Vec<u8> {
    // D50 illuminant in s15Fixed16Number
    const D50: [i32; 3] = [0x0000_F6D6, 0x0001_0000, 0x0000_D32D];
    let (r_xyz, g_xyz, b_xyz) = if adobe_rgb {
        (
            [0x0000_9C18_i32, 0x0000_4FA5, 0x0000_04FC],
            [0x0000_348D_i32, 0x0000_A02C, 0x0000_0F95],
            [0x0000_2631_i32, 0x0000_102F, 0x0000_BE9C],
        )
    } else {
        (
            [0x0000_6FA2_i32, 0x0000_38F5, 0x0000_0390],
            [0x0000_6299_i32, 0x0000_B785, 0x0000_18DA],
            [0x0000_24A0_i32, 0x0000_0F84, 0x0000_B6CF],
        )
    };

    let make_xyz = |vals: [i32; 3]| -> Vec<u8> {
        let mut v = Vec::with_capacity(20);
        v.extend_from_slice(b"XYZ ");
        v.extend_from_slice(&0u32.to_be_bytes());
        for x in vals {
            v.extend_from_slice(&x.to_be_bytes());
        }
        v
    };

    let make_curv_gamma = |u8fixed8: u16| -> Vec<u8> {
        let mut v = Vec::with_capacity(14);
        v.extend_from_slice(b"curv");
        v.extend_from_slice(&0u32.to_be_bytes());
        v.extend_from_slice(&1u32.to_be_bytes());
        v.extend_from_slice(&u8fixed8.to_be_bytes());
        v
    };

    let make_desc = |name: &[u8]| -> Vec<u8> {
        let mut ascii = name.to_vec();
        ascii.push(0);
        let mut v = Vec::with_capacity(12 + ascii.len() + 78);
        v.extend_from_slice(b"desc");
        v.extend_from_slice(&0u32.to_be_bytes());
        v.extend_from_slice(&(ascii.len() as u32).to_be_bytes());
        v.extend_from_slice(&ascii);
        v.resize(v.len() + 78, 0);
        v
    };

    let make_text = |text: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(8 + text.len() + 1);
        v.extend_from_slice(b"text");
        v.extend_from_slice(&0u32.to_be_bytes());
        v.extend_from_slice(text);
        v.push(0);
        v
    };

    let mut tags: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"desc", make_desc(if adobe_rgb { b"Synthetic AdobeRGB" } else { b"Synthetic sRGB" })),
        (*b"wtpt", make_xyz(D50)),
        (*b"rXYZ", make_xyz(r_xyz)),
        (*b"gXYZ", make_xyz(g_xyz)),
        (*b"bXYZ", make_xyz(b_xyz)),
        (*b"rTRC", make_curv_gamma(0x0233)), // gamma 2.2
        (*b"gTRC", make_curv_gamma(0x0233)),
        (*b"bTRC", make_curv_gamma(0x0233)),
        (*b"cprt", make_text(b"MVF Synthetic")),
    ];

    if let Some(c) = embed_cicp {
        let mut cicp_tag = Vec::with_capacity(12);
        cicp_tag.extend_from_slice(b"cicp");
        cicp_tag.extend_from_slice(&0u32.to_be_bytes());
        cicp_tag.extend_from_slice(&c);
        tags.push((*b"cicp", cicp_tag));
    }

    let tag_count = tags.len();
    let table_end = 128 + 4 + tag_count * 12;
    let mut data_section = Vec::new();
    let mut table = Vec::with_capacity(4 + tag_count * 12);
    table.extend_from_slice(&(tag_count as u32).to_be_bytes());

    for (sig, payload) in tags {
        while data_section.len() % 4 != 0 {
            data_section.push(0);
        }
        let offset = (table_end + data_section.len()) as u32;
        let size = payload.len() as u32;
        table.extend_from_slice(&sig);
        table.extend_from_slice(&offset.to_be_bytes());
        table.extend_from_slice(&size.to_be_bytes());
        data_section.extend_from_slice(&payload);
    }
    while data_section.len() % 4 != 0 {
        data_section.push(0);
    }

    let total_size = (table_end + data_section.len()) as u32;
    let mut header = [0u8; 128];
    header[0..4].copy_from_slice(&total_size.to_be_bytes());
    header[4..8].copy_from_slice(b"mvf ");
    // ICC v2.1.0 (or v4.4.0 when cicp tag present)
    let version: u32 = if embed_cicp.is_some() { 0x0440_0000 } else { 0x0210_0000 };
    header[8..12].copy_from_slice(&version.to_be_bytes());
    header[12..16].copy_from_slice(b"mntr");
    header[16..20].copy_from_slice(b"RGB ");
    header[20..24].copy_from_slice(b"XYZ ");
    header[36..40].copy_from_slice(b"acsp");
    header[68..72].copy_from_slice(&D50[0].to_be_bytes());
    header[72..76].copy_from_slice(&D50[1].to_be_bytes());
    header[76..80].copy_from_slice(&D50[2].to_be_bytes());

    let mut out = Vec::with_capacity(total_size as usize);
    out.extend_from_slice(&header);
    out.extend_from_slice(&table);
    out.extend_from_slice(&data_section);
    out
}

/// Builds a PNG `iCCP` chunk payload wrapping raw ICC profile bytes.
pub fn make_iccp_payload(name: &[u8], icc_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(name);
    out.push(0); // NUL separator
    out.push(0); // compression method = zlib
    out.extend_from_slice(&compress_to_vec_zlib(icc_bytes, 6));
    out
}

/// Builds a minimal little-endian TIFF payload setting Orientation (`0x0112`) in IFD0.
/// When `cyclic` is true, sets `next_ifd` to loop directly back to IFD0 (offset 8).
pub fn build_tiff_exif(orientation: u16, cyclic: bool) -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II"); // Little-endian
    tiff.extend_from_slice(&42u16.to_le_bytes()); // TIFF magic
    tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8
    // IFD0: 1 entry (Orientation 0x0112, SHORT=3, count=1, value=orientation)
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&0u16.to_le_bytes());
    // Next IFD offset: 8 (self-loop cycle) or 0 (end)
    let next_ifd: u32 = if cyclic { 8 } else { 0 };
    tiff.extend_from_slice(&next_ifd.to_le_bytes());
    tiff
}

/// Builds a valid minimal ITU-T T.81 baseline YCbCr JPEG (dimensions multiples of 8)
/// with optional custom APP segments and optional trailing bytes.
pub fn build_minimal_jpeg(
    width: u16,
    height: u16,
    extra_segments: &[(u8, &[u8])],
    trailing: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    // SOI
    out.extend_from_slice(&[0xFF, 0xD8]);

    // Optional extra APPn/COM segments
    for &(marker, payload) in extra_segments {
        let len = (payload.len() + 2) as u16;
        out.push(0xFF);
        out.push(marker);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(payload);
    }

    // DQT: table 0, all 1s
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
    out.extend_from_slice(&[1u8; 64]);

    // SOF0: 8-bit, 3 components (Y, Cb, Cr), 1:1:1 sampling
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[
        3, // 3 components
        1, 0x11, 0, // Y
        2, 0x11, 0, // Cb
        3, 0x11, 0, // Cr
    ]);

    // DHT: DC table 0 (symbol 0x00 -> bit 0; symbol 0x01 -> bits 10)
    out.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x15, 0x00]);
    out.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&[0x00, 0x01]);

    // DHT: AC table 0 (symbol 0x00 EOB -> bit 0; symbol 0x01 -> bits 10)
    out.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x15, 0x10]);
    out.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&[0x00, 0x01]);

    // SOS: 3 components, DC/AC table 0
    out.extend_from_slice(&[
        0xFF, 0xDA, 0x00, 0x0C, 3, 1, 0x00, 2, 0x00, 3, 0x00, 0x00, 0x3F, 0x00,
    ]);

    // Entropy stream: 6 zero bits per 8x8 MCU, padded with 1s to byte boundary.
    let mcu_w = ((width as usize) + 7) / 8;
    let mcu_h = ((height as usize) + 7) / 8;
    let total_zero_bits = mcu_w * mcu_h * 6;
    let full_zero_bytes = total_zero_bits / 8;
    let rem_zero_bits = total_zero_bits % 8;
    out.resize(out.len() + full_zero_bytes, 0x00);
    if rem_zero_bits > 0 {
        let pad_ones: u8 = (1u8 << (8 - rem_zero_bits)) - 1;
        out.push(pad_ones);
    }

    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
    out.extend_from_slice(trailing);
    out
}

/// 1. Valid RGBA PNG with 256 trailing bytes appended after `IEND`.
pub fn png_trailing_bytes() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 6);
    let mut rgba = vec![0u8; 4 * 4 * 4];
    for i in 0..16 {
        rgba[i * 4] = 40 + (i as u8) * 10;
        rgba[i * 4 + 1] = 120;
        rgba[i * 4 + 2] = 200;
        rgba[i * 4 + 3] = 255;
    }
    let idat = compress_unfiltered_rows(&rgba, 16, 4);
    let trailing = vec![0xABu8; 256];
    build_raw_png(&[(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &[])], &trailing)
}

/// 2. Valid baseline JPEG with 256 trailing bytes appended after `FF D9`.
pub fn jpeg_trailing_bytes() -> Vec<u8> {
    let trailing = vec![0xCDu8; 256];
    build_minimal_jpeg(8, 8, &[], &trailing)
}

/// 3. Indexed PLTE + tRNS (Color Type 3) PNG with hidden non-zero RGB in `alpha == 0` entry.
pub fn png_plte_trns_hidden_rgb() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 3);
    // Palette: entry 0 = hidden magenta (250, 12, 99) with alpha 0; entry 1 = opaque teal (20, 180, 160).
    let plte: [u8; 6] = [250, 12, 99, 20, 180, 160];
    let trns: [u8; 2] = [0, 255];
    // 4x4 grid: top-left pixel opaque (index 1), remaining 15 pixels transparent (index 0).
    let mut indices = vec![0u8; 16];
    indices[0] = 1;
    let idat = compress_unfiltered_rows(&indices, 4, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"PLTE", &plte),
            (b"tRNS", &trns),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 4. Truecolor RGB + single-key tRNS (Color Type 2) PNG with hidden RGB `(17, 222, 88)` on `alpha == 0` pixels.
pub fn png_rgb_trns_hidden_rgb() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    // 6-byte tRNS key: R=17, G=222, B=88
    let trns: [u8; 6] = [0, 17, 0, 222, 0, 88];
    let mut rgb = vec![0u8; 4 * 4 * 3];
    for i in 0..16 {
        if i == 0 {
            rgb[i * 3] = 200;
            rgb[i * 3 + 1] = 40;
            rgb[i * 3 + 2] = 30;
        } else {
            rgb[i * 3] = 17;
            rgb[i * 3 + 1] = 222;
            rgb[i * 3 + 2] = 88;
        }
    }
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"tRNS", &trns),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 4b. Grayscale + single-key tRNS (Color Type 0, 8-bit) PNG with 2-byte BE key `128`.
pub fn png_gray_trns_hidden() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 0);
    // 2-byte BE tRNS key: Gray = 128
    let trns: [u8; 2] = [0, 128];
    let mut gray = vec![128u8; 16];
    gray[0] = 210; // Top-left pixel opaque; remaining 15 pixels match tRNS key 128 -> alpha 0.
    let idat = compress_unfiltered_rows(&gray, 4, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"tRNS", &trns),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 5. 16-bit RGBA PNG containing boundary values separating deterministic integer rounding from STRIP_16 in both directions.
pub fn png_16bit_rounding() -> Vec<u8> {
    // 4x1 16-bit RGBA PNG
    let ihdr = make_ihdr(4, 1, 16, 6);
    let samples: [[u16; 4]; 4] = [
        [0x0080, 0x0081, 0x00FF, 0xFFFF], // rounded: [0, 1, 1, 255];    STRIP_16: [0, 0, 0, 255]
        [0x0180, 0x0182, 0x40E0, 0xFFFF], // rounded: [1, 2, 65, 255];   STRIP_16: [1, 1, 64, 255]
        [0x7FFF, 0x8000, 0xFF00, 0xFFFF], // rounded: [127, 128, 254, 255]; STRIP_16: [127, 128, 255, 255]
        [0x0000, 0x4000, 0xC000, 0xFFFF], // rounded: [0, 64, 191, 255]; STRIP_16: [0, 64, 192, 255]
    ];
    let mut raw_row = Vec::with_capacity(4 * 8);
    for px in &samples {
        for &s in px {
            raw_row.extend_from_slice(&s.to_be_bytes());
        }
    }
    let idat = compress_unfiltered_rows(&raw_row, 32, 1);
    build_raw_png(&[(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &[])], &[])
}

/// 6. Valid PNG with HDR PQ (`transfer = 16`) `cICP` chunk `[9, 16, 0, 1]`.
pub fn png_cicp_hdr_pq() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let cicp: [u8; 4] = [9, 16, 0, 1];
    let rgb = vec![120u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"cICP", &cicp),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 7. Valid PNG with HDR HLG (`transfer = 18`) `cICP` chunk `[9, 18, 0, 1]`.
pub fn png_cicp_hdr_hlg() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let cicp: [u8; 4] = [9, 18, 0, 1];
    let rgb = vec![180u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"cICP", &cicp),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 8. Valid PNG with benign spec fallback `sRGB` + `gAMA = 45455` + canonical sRGB `cHRM`.
pub fn png_benign_srgb_gama() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let srgb: [u8; 1] = [0];
    let gama = 45_455u32.to_be_bytes();
    let chrm_vals: [u32; 8] = [31_270, 32_900, 64_000, 33_000, 30_000, 60_000, 15_000, 6_000];
    let mut chrm = [0u8; 32];
    for (i, &v) in chrm_vals.iter().enumerate() {
        chrm[i * 4..(i + 1) * 4].copy_from_slice(&v.to_be_bytes());
    }
    let rgb = vec![90u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"sRGB", &srgb),
            (b"gAMA", &gama),
            (b"cHRM", &chrm),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 9. PNG with conflicting `iCCP` + `sRGB` chunks.
pub fn png_conflict_iccp_srgb() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let icc = build_synthetic_icc_profile(false, None);
    let iccp = make_iccp_payload(b"sRGB", &icc);
    let srgb: [u8; 1] = [0];
    let rgb = vec![110u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"iCCP", &iccp),
            (b"sRGB", &srgb),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 10. PNG with conflicting `sRGB` + non-canonical `gAMA = 100000`.
pub fn png_conflict_srgb_bad_gama() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let srgb: [u8; 1] = [0];
    let gama = 100_000u32.to_be_bytes();
    let rgb = vec![140u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"sRGB", &srgb),
            (b"gAMA", &gama),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 11. JPEG with cyclic EXIF IFD0 loop in APP1.
pub fn jpeg_exif_cycle() -> Vec<u8> {
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&build_tiff_exif(6, true));
    build_minimal_jpeg(8, 8, &[(0xE1, &app1)], &[])
}

/// 12. PNG with cyclic EXIF IFD0 loop in `eXIf` chunk (no `Exif\0\0` prefix).
pub fn png_exif_cycle() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let tiff = build_tiff_exif(6, true);
    let rgb = vec![50u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"eXIf", &tiff),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 13. PNG with valid `eXIf` Orientation = 6 (90° CW rotation, 6x4 -> 4x6).
pub fn png_exif_orientation_6() -> Vec<u8> {
    let ihdr = make_ihdr(6, 4, 8, 2);
    let tiff = build_tiff_exif(6, false);
    let mut rgb = vec![0u8; 6 * 4 * 3];
    for y in 0..4 {
        for x in 0..6 {
            let off = (y * 6 + x) * 3;
            rgb[off] = (x * 40) as u8;
            rgb[off + 1] = (y * 60) as u8;
            rgb[off + 2] = 100;
        }
    }
    let idat = compress_unfiltered_rows(&rgb, 18, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"eXIf", &tiff),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 14. JPEG (16x8) with APP1 EXIF Orientation = 6 AND an embedded thumbnail `FF D9` inside APP1.
pub fn jpeg_exif_orientation_6_with_thumb_eoi() -> Vec<u8> {
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&build_tiff_exif(6, false));
    // Embedded fake thumbnail SOI + EOI inside APP1 segment: Stage 0 MUST NOT truncate here!
    app1.extend_from_slice(&[0xFF, 0xD8, 0x12, 0x34, 0xFF, 0xD9]);
    build_minimal_jpeg(16, 8, &[(0xE1, &app1)], &[])
}

/// 15. Progressive JPEG containing 100 SOS markers (exceeds max_progressive_scans = 16).
pub fn jpeg_100_scans_progressive() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0xFF, 0xD8]);
    // SOF2 (Progressive DCT), 8x8, 3 components
    out.extend_from_slice(&[
        0xFF, 0xC2, 0x00, 0x11, 0x08, 0x00, 0x08, 0x00, 0x08, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0,
    ]);
    // 100 consecutive SOS scans
    for _ in 0..100 {
        out.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x08, 1, 1, 0x00, 0x00, 0x00, 0x00,
        ]);
        out.push(0x03);
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

/// 16. PNG with >16 tiny 1-byte IDAT chunks (anti-slowloris IDAT flood).
pub fn png_idat_1byte_flood() -> Vec<u8> {
    let ihdr = make_ihdr(8, 8, 8, 6);
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for (i, byte) in rgba.iter_mut().enumerate() {
        *byte = ((i * 37) & 0xFF) as u8;
    }
    let compressed = compress_unfiltered_rows(&rgba, 32, 8);
    let mut out = Vec::new();
    out.extend_from_slice(&PNG_SIGNATURE);
    let _ = write_png_chunk(&mut out, b"IHDR", &ihdr);
    for b in &compressed {
        let _ = write_png_chunk(&mut out, b"IDAT", &[*b]);
    }
    let _ = write_png_chunk(&mut out, b"IEND", &[]);
    out
}

/// 17. PNG pixel-bomb header declaring 5000x5000 (25 MP > 16 MP Stage 0 cap).
pub fn png_pixel_bomb_header() -> Vec<u8> {
    let ihdr = make_ihdr(5_000, 5_000, 8, 6);
    build_raw_png(&[(b"IHDR", &ihdr), (b"IEND", &[])], &[])
}

/// 18. PNG inflate-bomb whose IDAT stream decompresses past exact expected raw scanline bytes.
pub fn png_inflate_bomb() -> Vec<u8> {
    // 4x4 RGB expects 4 * (1 + 12) = 52 raw bytes; feed 4096 zero bytes compressed.
    let ihdr = make_ihdr(4, 4, 8, 2);
    let huge_zeros = vec![0u8; 4096];
    let idat = compress_to_vec_zlib(&huge_zeros, 6);
    build_raw_png(&[(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &[])], &[])
}

/// 19. RGBA PNG with valid 9-byte `pHYs` (300 DPI = 11811 px/m, unit=1) + semi-transparency.
pub fn png_with_valid_phys() -> Vec<u8> {
    let ihdr = make_ihdr(8, 8, 8, 6);
    let mut phys = [0u8; 9];
    phys[0..4].copy_from_slice(&11_811u32.to_be_bytes());
    phys[4..8].copy_from_slice(&11_811u32.to_be_bytes());
    phys[8] = 1;
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for y in 0..8 {
        for x in 0..8 {
            let off = (y * 8 + x) * 4;
            if x < 3 && y < 3 {
                rgba[off] = 220;
                rgba[off + 1] = 60;
                rgba[off + 2] = 40;
                rgba[off + 3] = 255;
            } else if x == 3 && y < 3 {
                rgba[off] = 80;
                rgba[off + 1] = 180;
                rgba[off + 2] = 240;
                rgba[off + 3] = 128;
            } else {
                // Hidden ghost RGB on alpha == 0 pixels
                rgba[off] = 255;
                rgba[off + 1] = 0;
                rgba[off + 2] = 255;
                rgba[off + 3] = 0;
            }
        }
    }
    let idat = compress_unfiltered_rows(&rgba, 32, 8);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"pHYs", &phys),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 20. PNG carrying APNG `acTL` marker + valid static frame.
pub fn png_apng_marker() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let mut actl = [0u8; 8];
    actl[0..4].copy_from_slice(&2u32.to_be_bytes()); // num_frames = 2
    actl[4..8].copy_from_slice(&0u32.to_be_bytes()); // num_plays = infinite
    let rgb = vec![64u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"acTL", &actl),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 21. JPEG carrying an APP2 `MPF\0` Multi-Picture Format marker.
pub fn jpeg_mpf_marker() -> Vec<u8> {
    let mpf = b"MPF\0II*\0\x08\x00\x00\x00\x00\x00\x00\x00\x00\x00";
    build_minimal_jpeg(8, 8, &[(0xE2, mpf)], &[])
}

/// 22. PNG with a valid non-sRGB ICC profile (synthetic Adobe RGB 1998).
pub fn png_non_srgb_icc() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 6);
    let icc = build_synthetic_icc_profile(true, None);
    let iccp = make_iccp_payload(b"AdobeRGB", &icc);
    let mut rgba = vec![0u8; 4 * 4 * 4];
    for px in rgba.chunks_exact_mut(4) {
        px[0] = 30;
        px[1] = 220;
        px[2] = 40;
        px[3] = 200;
    }
    let idat = compress_unfiltered_rows(&rgba, 16, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"iCCP", &iccp),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 23. PNG with `iCCP` containing an embedded ICC v4 `cicp` tag with HDR PQ (`transfer = 16`).
pub fn png_icc_with_hdr_cicp() -> Vec<u8> {
    let ihdr = make_ihdr(4, 4, 8, 2);
    let icc = build_synthetic_icc_profile(false, Some([9, 16, 0, 1]));
    let iccp = make_iccp_payload(b"HDR_PQ_ICC", &icc);
    let rgb = vec![100u8; 4 * 4 * 3];
    let idat = compress_unfiltered_rows(&rgb, 12, 4);
    build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"iCCP", &iccp),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    )
}

/// 24. PNG with invalid CRC-32 to exercise corrupt container handling.
pub fn png_invalid_crc() -> Vec<u8> {
    let mut png = png_benign_srgb_gama();
    // Flip a bit in the IHDR CRC (bytes 29..33)
    if png.len() > 32 {
        png[32] ^= 0x01;
    }
    png
}

/// Returns the complete deterministic `SyntheticAdversarial` corpus used by `mvf-cli --include-synthetic`.
pub fn generate_corpus() -> Vec<SyntheticCase> {
    vec![
        SyntheticCase {
            filename: "01_png_trailing_bytes.png",
            bytes: png_trailing_bytes(),
        },
        SyntheticCase {
            filename: "02_jpeg_trailing_bytes.jpg",
            bytes: jpeg_trailing_bytes(),
        },
        SyntheticCase {
            filename: "03_png_plte_trns_hidden_rgb.png",
            bytes: png_plte_trns_hidden_rgb(),
        },
        SyntheticCase {
            filename: "04_png_rgb_trns_hidden_rgb.png",
            bytes: png_rgb_trns_hidden_rgb(),
        },
        SyntheticCase {
            filename: "05_png_16bit_rounding.png",
            bytes: png_16bit_rounding(),
        },
        SyntheticCase {
            filename: "06_png_cicp_hdr_pq.png",
            bytes: png_cicp_hdr_pq(),
        },
        SyntheticCase {
            filename: "07_png_cicp_hdr_hlg.png",
            bytes: png_cicp_hdr_hlg(),
        },
        SyntheticCase {
            filename: "08_png_benign_srgb_gama.png",
            bytes: png_benign_srgb_gama(),
        },
        SyntheticCase {
            filename: "09_png_conflict_iccp_srgb.png",
            bytes: png_conflict_iccp_srgb(),
        },
        SyntheticCase {
            filename: "10_png_conflict_srgb_bad_gama.png",
            bytes: png_conflict_srgb_bad_gama(),
        },
        SyntheticCase {
            filename: "11_jpeg_exif_cycle.jpg",
            bytes: jpeg_exif_cycle(),
        },
        SyntheticCase {
            filename: "12_png_exif_cycle.png",
            bytes: png_exif_cycle(),
        },
        SyntheticCase {
            filename: "13_png_exif_orientation_6.png",
            bytes: png_exif_orientation_6(),
        },
        SyntheticCase {
            filename: "14_jpeg_exif_orient6_thumb_eoi.jpg",
            bytes: jpeg_exif_orientation_6_with_thumb_eoi(),
        },
        SyntheticCase {
            filename: "15_jpeg_100_scans_progressive.jpg",
            bytes: jpeg_100_scans_progressive(),
        },
        SyntheticCase {
            filename: "16_png_idat_1byte_flood.png",
            bytes: png_idat_1byte_flood(),
        },
        SyntheticCase {
            filename: "17_png_pixel_bomb_header.png",
            bytes: png_pixel_bomb_header(),
        },
        SyntheticCase {
            filename: "18_png_inflate_bomb.png",
            bytes: png_inflate_bomb(),
        },
        SyntheticCase {
            filename: "19_png_valid_phys_semi_alpha.png",
            bytes: png_with_valid_phys(),
        },
        SyntheticCase {
            filename: "20_png_apng_marker.png",
            bytes: png_apng_marker(),
        },
        SyntheticCase {
            filename: "21_jpeg_mpf_marker.jpg",
            bytes: jpeg_mpf_marker(),
        },
        SyntheticCase {
            filename: "22_png_non_srgb_icc.png",
            bytes: png_non_srgb_icc(),
        },
        SyntheticCase {
            filename: "23_png_icc_hdr_cicp.png",
            bytes: png_icc_with_hdr_cicp(),
        },
        SyntheticCase {
            filename: "24_png_invalid_crc.png",
            bytes: png_invalid_crc(),
        },
    ]
}
