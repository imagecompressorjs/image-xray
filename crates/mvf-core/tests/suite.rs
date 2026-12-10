use mvf_core::{
    ai_safe_export, decode, design_clean, exif, inspect, stage0, synthetic, AiSafeOptions,
    ColorConflict, InspectOptions, LimitsConfig, MvfError,
};

/// Helper: decodes a canonical PNG produced by `mvf-core` directly back into straight RGBA.
fn decode_clean_rgba(png_bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let limits = LimitsConfig::default();
    let s0 = stage0::scan_container(png_bytes, &limits).expect("clean PNG must pass Stage 0");
    let dec = decode::decode_to_straight_rgba(png_bytes, &s0, &limits)
        .expect("clean PNG must decode cleanly");
    (dec.rgba, dec.width, dec.height)
}

fn flip_horizontal(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) * 4;
            let dst = (y * w + (w - 1 - x)) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    out
}

fn flip_vertical(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) * 4;
            let dst = ((h - 1 - y) * w + x) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    out
}

#[test]
fn test_trailing_bytes_png_and_jpeg_detection_and_stripping() {
    let limits = LimitsConfig::default();

    // PNG trailing bytes
    let png = synthetic::png_trailing_bytes();
    let rep = inspect(&png, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(rep.forensics.trailing_bytes, 256);

    let dc = design_clean(&png, &limits).unwrap();
    let dc_rep = inspect(&dc.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(dc_rep.forensics.trailing_bytes, 0);

    let ai = ai_safe_export(&png, &limits, &AiSafeOptions::default()).unwrap();
    let ai_rep = inspect(&ai.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(ai_rep.forensics.trailing_bytes, 0);

    // JPEG trailing bytes
    let jpg = synthetic::jpeg_trailing_bytes();
    let jrep = inspect(&jpg, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(jrep.forensics.trailing_bytes, 256);

    let jdc = design_clean(&jpg, &limits).unwrap();
    let jdc_rep = inspect(&jdc.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(jdc_rep.forensics.trailing_bytes, 0);
}

#[test]
fn test_plte_trns_and_rgb_trns_hidden_alpha_zero_detection_and_scrub() {
    let limits = LimitsConfig::default();
    let opts = InspectOptions {
        include_xray_buffers: true,
    };

    // 1. Color Type 3: PLTE + tRNS
    let plte_png = synthetic::png_plte_trns_hidden_rgb();
    let rep = inspect(&plte_png, &limits, &opts).unwrap();
    assert!(rep.forensics.is_indexed_plte_trns);
    assert_eq!(rep.xray.zero_alpha_pixel_count, 15);
    assert_eq!(rep.xray.zero_alpha_non_uniform_rgb_count, 15);
    assert!((rep.xray.zero_alpha_non_uniform_rgb_pct - 100.0).abs() < 1e-6);
    // Raw RGB X-Ray buffer must expose the hidden palette RGB (250, 12, 99) at pixel (3, 3)
    let raw = &rep.xray.buffers.as_ref().unwrap().raw_rgb_alpha_stripped;
    let far_off = (3 * 4 + 3) * 3;
    assert_eq!(&raw[far_off..far_off + 3], &[250, 12, 99]);

    // design_clean must convert to canonical Color Type 6 RGBA and scrub distance>=3 pixel (3,3) to (0,0,0,0)
    let cleaned = design_clean(&plte_png, &limits).unwrap();
    assert!(cleaned.has_alpha);
    let cleaned_rep = inspect(&cleaned.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(cleaned_rep.forensics.png_color_type, Some(6));
    let (rgba, _, _) = decode_clean_rgba(&cleaned.png_bytes);
    let far_rgba = (3 * 4 + 3) * 4;
    assert_eq!(&rgba[far_rgba..far_rgba + 4], &[0, 0, 0, 0]);
    // Distance-1 neighbor (1, 0) should receive bled RGB from opaque pixel (0, 0) = (20, 180, 160), NOT (250, 12, 99)
    let d1_off = 4;
    assert_eq!(&rgba[d1_off..d1_off + 4], &[20, 180, 160, 0]);

    // 2. Color Type 2: RGB + single-key tRNS
    let rgb_trns_png = synthetic::png_rgb_trns_hidden_rgb();
    let rep2 = inspect(&rgb_trns_png, &limits, &opts).unwrap();
    assert!(rep2.forensics.has_trns);
    assert!(!rep2.forensics.is_indexed_plte_trns);
    assert_eq!(rep2.xray.zero_alpha_pixel_count, 15);
    assert_eq!(rep2.xray.zero_alpha_non_uniform_rgb_count, 15);
    let raw2 = &rep2.xray.buffers.as_ref().unwrap().raw_rgb_alpha_stripped;
    assert_eq!(&raw2[far_off..far_off + 3], &[17, 222, 88]);

    let cleaned2 = design_clean(&rgb_trns_png, &limits).unwrap();
    let (rgba2, _, _) = decode_clean_rgba(&cleaned2.png_bytes);
    assert_eq!(&rgba2[far_rgba..far_rgba + 4], &[0, 0, 0, 0]);
    assert_eq!(&rgba2[d1_off..d1_off + 4], &[200, 40, 30, 0]);

    // 3. Color Type 0: Grayscale 8-bit + 2-byte BE single-key tRNS
    let gray_trns_png = synthetic::png_gray_trns_hidden();
    let rep3 = inspect(&gray_trns_png, &limits, &opts).unwrap();
    assert!(rep3.forensics.has_trns);
    assert_eq!(rep3.xray.zero_alpha_pixel_count, 15);
    assert_eq!(rep3.xray.zero_alpha_non_uniform_rgb_count, 15);
    let raw3 = &rep3.xray.buffers.as_ref().unwrap().raw_rgb_alpha_stripped;
    assert_eq!(&raw3[far_off..far_off + 3], &[128, 128, 128]);

    let cleaned3 = design_clean(&gray_trns_png, &limits).unwrap();
    let (rgba3, _, _) = decode_clean_rgba(&cleaned3.png_bytes);
    assert_eq!(&rgba3[far_rgba..far_rgba + 4], &[0, 0, 0, 0]);
    assert_eq!(&rgba3[d1_off..d1_off + 4], &[210, 210, 210, 0]);
}

#[test]
fn test_16bit_png_deterministic_integer_rounding_vs_strip16() {
    let limits = LimitsConfig::default();
    let png16 = synthetic::png_16bit_rounding();
    let cleaned = design_clean(&png16, &limits).unwrap();
    let (rgba, w, h) = decode_clean_rgba(&cleaned.png_bytes);
    assert_eq!((w, h), (4, 1));

    // Pixel 0: [0x0080, 0x0081, 0x00FF, 0xFFFF] -> rounded [0, 1, 1, 255]
    // STRIP_16 truncation would have produced [0, 0, 0, 255] (rounds UP vs STRIP_16).
    assert_eq!(&rgba[0..4], &[0, 1, 1, 255]);
    assert_ne!(rgba[1], (0x0081u16 >> 8) as u8);
    assert_ne!(rgba[2], (0x00FFu16 >> 8) as u8);

    // Pixel 1: [0x0180, 0x0182, 0x40E0, 0xFFFF] -> rounded [1, 2, 65, 255]
    // STRIP_16 truncation would have produced [1, 1, 64, 255] (rounds UP vs STRIP_16).
    assert_eq!(&rgba[4..8], &[1, 2, 65, 255]);
    assert_ne!(rgba[5], (0x0182u16 >> 8) as u8);
    assert_ne!(rgba[6], (0x40E0u16 >> 8) as u8);

    // Pixel 2: [0x7FFF, 0x8000, 0xFF00, 0xFFFF] -> rounded [127, 128, 254, 255]
    // STRIP_16 truncation would have produced [127, 128, 255, 255] (rounds DOWN vs STRIP_16).
    assert_eq!(&rgba[8..12], &[127, 128, 254, 255]);
    assert_ne!(rgba[10], (0xFF00u16 >> 8) as u8);

    // Pixel 3: [0x0000, 0x4000, 0xC000, 0xFFFF] -> rounded [0, 64, 191, 255]
    // STRIP_16 truncation would have produced [0, 64, 192, 255] (rounds DOWN vs STRIP_16).
    assert_eq!(&rgba[12..16], &[0, 64, 191, 255]);
    assert_ne!(rgba[14], (0xC000u16 >> 8) as u8);
}

#[test]
fn test_hdr_cicp_pq_and_hlg_inspect_succeeds_cleaners_fail_closed() {
    let limits = LimitsConfig::default();

    // PQ (transfer = 16)
    let pq = synthetic::png_cicp_hdr_pq();
    let rep_pq = inspect(&pq, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_pq.forensics.has_hdr_cicp);
    assert_eq!(rep_pq.forensics.cicp.unwrap().transfer_characteristics, 16);
    assert_eq!(
        design_clean(&pq, &limits).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 16 }
    );
    assert_eq!(
        ai_safe_export(&pq, &limits, &AiSafeOptions::default()).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 16 }
    );

    // HLG (transfer = 18)
    let hlg = synthetic::png_cicp_hdr_hlg();
    let rep_hlg = inspect(&hlg, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_hlg.forensics.has_hdr_cicp);
    assert_eq!(rep_hlg.forensics.cicp.unwrap().transfer_characteristics, 18);
    assert_eq!(
        design_clean(&hlg, &limits).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 18 }
    );
    assert_eq!(
        ai_safe_export(&hlg, &limits, &AiSafeOptions::default()).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 18 }
    );

    // Embedded ICC v4 cicp tag with PQ (transfer = 16)
    let icc_pq = synthetic::png_icc_with_hdr_cicp();
    let rep_icc_pq = inspect(&icc_pq, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_icc_pq.forensics.has_hdr_cicp);
    assert_eq!(
        rep_icc_pq.forensics.icc_cicp.unwrap().transfer_characteristics,
        16
    );
    assert_eq!(
        design_clean(&icc_pq, &limits).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 16 }
    );
}

#[test]
fn test_factual_color_conflicts_vs_benign_srgb_fallback() {
    let limits = LimitsConfig::default();

    // Benign sRGB + gAMA 45455 + canonical cHRM -> ZERO conflicts
    let benign = synthetic::png_benign_srgb_gama();
    let rep_benign = inspect(&benign, &limits, &InspectOptions::default()).unwrap();
    assert!(
        rep_benign.forensics.color_conflicts.is_empty(),
        "benign sRGB fallback must not be flagged: {:?}",
        rep_benign.forensics.color_conflicts
    );

    // iCCP + sRGB -> MUST flag IccpWithSrgb
    let iccp_srgb = synthetic::png_conflict_iccp_srgb();
    let rep_iccp_srgb = inspect(&iccp_srgb, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_iccp_srgb
        .forensics
        .color_conflicts
        .contains(&ColorConflict::IccpWithSrgb));

    // sRGB + gAMA 100000 -> MUST flag SrgbWithNonCanonicalGama
    let bad_gama = synthetic::png_conflict_srgb_bad_gama();
    let rep_bad_gama = inspect(&bad_gama, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_bad_gama
        .forensics
        .color_conflicts
        .contains(&ColorConflict::SrgbWithNonCanonicalGama { gama: 100_000 }));
}

#[test]
fn test_cycle_safe_exif_rejection_jpeg_and_png_plus_embedded_thumb_eoi() {
    let limits = LimitsConfig::default();

    // JPEG APP1 IFD cycle
    let jpg_cycle = synthetic::jpeg_exif_cycle();
    assert_eq!(
        inspect(&jpg_cycle, &limits, &InspectOptions::default()).unwrap_err(),
        MvfError::ExifCycle
    );

    // PNG eXIf IFD cycle (starting directly at II/MM byte 0)
    let png_cycle = synthetic::png_exif_cycle();
    assert_eq!(
        inspect(&png_cycle, &limits, &InspectOptions::default()).unwrap_err(),
        MvfError::ExifCycle
    );

    // Valid JPEG with Orientation = 6 AND an embedded thumbnail FF D9 inside APP1
    let jpg_orient6 = synthetic::jpeg_exif_orientation_6_with_thumb_eoi();
    let rep = inspect(&jpg_orient6, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(rep.forensics.raw_width, 16);
    assert_eq!(rep.forensics.raw_height, 8);
    assert_eq!(rep.forensics.exif_orientation, 6);
    assert_eq!(rep.forensics.oriented_width, 8);
    assert_eq!(rep.forensics.oriented_height, 16);
    assert_eq!(rep.forensics.trailing_bytes, 0);

    let dc = design_clean(&jpg_orient6, &limits).unwrap();
    assert_eq!((dc.width, dc.height), (8, 16));

    // Valid PNG eXIf Orientation = 6 (6x4 -> 4x6)
    let png_orient6 = synthetic::png_exif_orientation_6();
    let dc_png = design_clean(&png_orient6, &limits).unwrap();
    assert_eq!((dc_png.width, dc_png.height), (4, 6));
}

#[test]
fn test_adversarial_stage0_guards_progressive_idat_flood_pixel_and_inflate_bombs() {
    let limits = LimitsConfig::default();
    assert_eq!(limits.max_file_bytes, 64 * 1024 * 1024);

    // File-size guard check using a small custom limit (avoids allocating >64 MiB in unit tests)
    let tiny_limits = LimitsConfig {
        max_file_bytes: 64,
        ..LimitsConfig::default()
    };
    let sample_png = synthetic::png_benign_srgb_gama();
    assert!(sample_png.len() > tiny_limits.max_file_bytes);
    assert_eq!(
        inspect(&sample_png, &tiny_limits, &InspectOptions::default()).unwrap_err(),
        MvfError::FileTooLarge {
            size: sample_png.len(),
            limit: 64,
        }
    );

    // 100-scan progressive JPEG
    let prog = synthetic::jpeg_100_scans_progressive();
    assert!(matches!(
        inspect(&prog, &limits, &InspectOptions::default()),
        Err(MvfError::ProgressiveScanLimitExceeded { .. })
    ));

    // 1-byte IDAT chunk flood (>16 chunks, <1024 B/chunk)
    let flood = synthetic::png_idat_1byte_flood();
    assert!(matches!(
        inspect(&flood, &limits, &InspectOptions::default()),
        Err(MvfError::IdatFlood { .. })
    ));

    // Pixel bomb header (5000x5000 = 25 MP > 16 MP)
    let pbomb = synthetic::png_pixel_bomb_header();
    assert!(matches!(
        inspect(&pbomb, &limits, &InspectOptions::default()),
        Err(MvfError::PixelsExceeded {
            pixels: 25_000_000,
            ..
        })
    ));

    // Inflate bomb (IDAT expands beyond exact expected raw scanline bytes)
    let ibomb = synthetic::png_inflate_bomb();
    assert!(matches!(
        inspect(&ibomb, &limits, &InspectOptions::default()),
        Err(MvfError::DecompressionBomb { .. })
    ));
}

#[test]
fn test_2px_edge_bleed_exact_flip_symmetry_and_semi_transparent_preservation() {
    let limits = LimitsConfig::default();
    let w = 10usize;
    let h = 10usize;
    let mut rgba = vec![0u8; w * h * 4];

    // Fill all alpha == 0 pixels with distinct hidden garbage RGB
    for y in 0..h {
        for x in 0..w {
            let off = (y * w + x) * 4;
            rgba[off] = ((x * 23 + y * 17) & 0xFF) as u8;
            rgba[off + 1] = 200;
            rgba[off + 2] = 150;
            rgba[off + 3] = 0;
        }
    }

    // Place an asymmetric shape with both opaque and semi-transparent pixels
    let visible_pixels: &[(usize, usize, [u8; 4])] = &[
        (2, 2, [240, 20, 10, 255]),
        (3, 2, [20, 220, 40, 128]), // semi-transparent
        (2, 3, [10, 40, 230, 64]),  // semi-transparent
        (4, 3, [200, 180, 50, 200]), // semi-transparent
    ];
    for &(x, y, px) in visible_pixels {
        let off = (y * w + x) * 4;
        rgba[off..off + 4].copy_from_slice(&px);
    }

    let make_png = |buf: &[u8]| -> Vec<u8> {
        let ihdr = synthetic::make_ihdr(w as u32, h as u32, 8, 6);
        let idat = synthetic::compress_unfiltered_rows(buf, w * 4, h);
        synthetic::build_raw_png(&[(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &[])], &[])
    };

    let orig_png = make_png(&rgba);
    let hflip_png = make_png(&flip_horizontal(&rgba, w, h));
    let vflip_png = make_png(&flip_vertical(&rgba, w, h));

    let clean_orig = decode_clean_rgba(&design_clean(&orig_png, &limits).unwrap().png_bytes).0;
    let clean_hflip = decode_clean_rgba(&design_clean(&hflip_png, &limits).unwrap().png_bytes).0;
    let clean_vflip = decode_clean_rgba(&design_clean(&vflip_png, &limits).unwrap().png_bytes).0;

    // 1. Exact horizontal flip symmetry (proves Pass-2 ping-pong has zero scan-order bias)
    assert_eq!(
        clean_orig,
        flip_horizontal(&clean_hflip, w, h),
        "horizontal flip symmetry violated in 2-px edge bleed"
    );

    // 2. Exact vertical flip symmetry
    assert_eq!(
        clean_orig,
        flip_vertical(&clean_vflip, w, h),
        "vertical flip symmetry violated in 2-px edge bleed"
    );

    // 3. Semi-transparent and opaque pixels strictly preserved bit-for-bit
    for &(x, y, px) in visible_pixels {
        let off = (y * w + x) * 4;
        assert_eq!(&clean_orig[off..off + 4], &px);
    }

    // 4. Pixels at Chebyshev distance >= 3 from all visible pixels MUST be strictly (0, 0, 0, 0)
    let far_off = (9 * w + 9) * 4;
    assert_eq!(&clean_orig[far_off..far_off + 4], &[0, 0, 0, 0]);

    // 5. Distance-2 pixel (0, 0) (Chebyshev distance 2 from (2, 2)) must receive bled RGB with alpha == 0
    assert_eq!(clean_orig[3], 0);
    assert_eq!(&clean_orig[0..3], &[240, 20, 10]);
}

#[test]
fn test_bit_exact_idempotence_phys_preservation_and_downscale_short_circuit() {
    let limits = LimitsConfig::default();

    // 1. design_clean: preserves valid pHYs and is bit-exact idempotent
    let phys_png = synthetic::png_with_valid_phys();
    let dc1 = design_clean(&phys_png, &limits).unwrap();
    assert!(dc1.preserved_phys.is_some());
    assert_eq!(dc1.preserved_phys.unwrap().ppu_x, 11_811);
    let dc1_rep = inspect(&dc1.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(dc1_rep.forensics.valid_phys, dc1.preserved_phys);

    let dc2 = design_clean(&dc1.png_bytes, &limits).unwrap();
    assert_eq!(
        dc1.png_bytes, dc2.png_bytes,
        "design_clean must be bit-exact idempotent"
    );

    // 2. ai_safe_export: strips pHYs, flattens to Color Type 2 RGB, short-circuits downscale, bit-exact idempotent
    let ai_opts = AiSafeOptions {
        background_rgb: [255, 255, 255],
        max_width: Some(6),
        max_height: Some(6),
    };
    let ai1 = ai_safe_export(&phys_png, &limits, &ai_opts).unwrap();
    assert!(!ai1.has_alpha);
    assert!(ai1.preserved_phys.is_none());
    assert_eq!((ai1.width, ai1.height), (6, 6));
    let ai1_rep = inspect(&ai1.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert!(ai1_rep.forensics.valid_phys.is_none());
    assert_eq!(ai1_rep.forensics.png_color_type, Some(2));
    assert_eq!(ai1_rep.forensics.ancillary_chunk_count, 0);

    // Pass 2 hits strict short-circuit (6 <= 6) and emits bit-exact identical PNG
    let ai2 = ai_safe_export(&ai1.png_bytes, &limits, &ai_opts).unwrap();
    assert_eq!(
        ai1.png_bytes, ai2.png_bytes,
        "ai_safe_export must be bit-exact idempotent"
    );

    // 3. Non-sRGB ICC profile bake + bit-exact idempotence (Pass 1 bakes AdobeRGB -> sRGB; Pass 2 is untagged identity)
    let icc_png = synthetic::png_non_srgb_icc();
    let icc_rep = inspect(&icc_png, &limits, &InspectOptions::default()).unwrap();
    assert!(icc_rep.forensics.has_icc_profile);
    assert!(icc_rep.forensics.icc_is_non_srgb);

    let icc_dc1 = design_clean(&icc_png, &limits).unwrap();
    let icc_dc2 = design_clean(&icc_dc1.png_bytes, &limits).unwrap();
    assert_eq!(
        icc_dc1.png_bytes, icc_dc2.png_bytes,
        "ICC-baked design_clean must be bit-exact idempotent"
    );
}

/// Helper to push a single 12-byte TIFF IFD entry in either little-endian (`II`) or big-endian (`MM`).
fn push_tiff_entry(
    buf: &mut Vec<u8>,
    little_endian: bool,
    tag: u16,
    field_type: u16,
    count: u32,
    value_u32: u32,
) {
    if little_endian {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&field_type.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&value_u32.to_le_bytes());
    } else {
        buf.extend_from_slice(&tag.to_be_bytes());
        buf.extend_from_slice(&field_type.to_be_bytes());
        buf.extend_from_slice(&count.to_be_bytes());
        buf.extend_from_slice(&value_u32.to_be_bytes());
    }
}

/// Helper to push a SHORT (type=3, count=1) TIFF IFD entry with proper left-justified 4-byte value field.
fn push_tiff_short_entry(buf: &mut Vec<u8>, little_endian: bool, tag: u16, val: u16) {
    if little_endian {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&3u16.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
    } else {
        buf.extend_from_slice(&tag.to_be_bytes());
        buf.extend_from_slice(&3u16.to_be_bytes());
        buf.extend_from_slice(&1u32.to_be_bytes());
        buf.extend_from_slice(&val.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
    }
}

#[test]
fn test_linear_exif_chains_canon_ii_and_kodak_mm_plus_multihop_cycle() {
    let limits = LimitsConfig::default();

    // 1. Canon PowerShot S30 (2).jpg layout:
    //    endian=II, magic=42, tiff_len=1352, IFD0 off=8 (10 tags, orient=1, next_ifd_off=0),
    //    plus an ExifIFD sub-IFD (0x8769) at offset 300 whose trailer omits next_ifd=0 and holds
    //    non-zero payload bytes (which previously triggered a false-positive EXIF_CYCLE).
    let mut canon_tiff = Vec::with_capacity(1352);
    canon_tiff.extend_from_slice(b"II");
    canon_tiff.extend_from_slice(&42u16.to_le_bytes());
    canon_tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8
    canon_tiff.extend_from_slice(&10u16.to_le_bytes()); // 10 tags in IFD0
    push_tiff_entry(&mut canon_tiff, true, 0x010F, 2, 6, 200); // Make
    push_tiff_entry(&mut canon_tiff, true, 0x0110, 2, 16, 210); // Model
    push_tiff_short_entry(&mut canon_tiff, true, 0x0112, 1); // Orientation = 1
    push_tiff_entry(&mut canon_tiff, true, 0x011A, 5, 1, 240); // XResolution
    push_tiff_entry(&mut canon_tiff, true, 0x011B, 5, 1, 248); // YResolution
    push_tiff_short_entry(&mut canon_tiff, true, 0x0128, 2); // ResolutionUnit
    push_tiff_entry(&mut canon_tiff, true, 0x0132, 2, 20, 256); // DateTime
    push_tiff_short_entry(&mut canon_tiff, true, 0x0213, 1); // YCbCrPositioning
    push_tiff_entry(&mut canon_tiff, true, 0x010E, 2, 4, 280); // ImageDescription
    push_tiff_entry(&mut canon_tiff, true, 0x8769, 4, 1, 300); // ExifIFD -> offset 300
    assert_eq!(canon_tiff.len(), 8 + 2 + 10 * 12);
    canon_tiff.extend_from_slice(&0u32.to_le_bytes()); // next_ifd_off = 0
    canon_tiff.resize(1352, 0);
    // Populate sub-IFD at offset 300 with 1 entry followed immediately by non-zero data (8u32,
    // or arbitrary ASCII) where a sub-IFD-walking parser would misread next_ifd=8 as a cycle.
    canon_tiff[300..302].copy_from_slice(&1u16.to_le_bytes());
    canon_tiff[302..304].copy_from_slice(&0x9000u16.to_le_bytes());
    canon_tiff[304..306].copy_from_slice(&7u16.to_le_bytes());
    canon_tiff[306..310].copy_from_slice(&4u32.to_le_bytes());
    canon_tiff[310..314].copy_from_slice(b"0220");
    canon_tiff[314..318].copy_from_slice(&8u32.to_le_bytes()); // non-zero bytes after sub-IFD

    assert_eq!(exif::parse_tiff_orientation(&canon_tiff), Ok(1));

    let mut canon_app1 = b"Exif\0\0".to_vec();
    canon_app1.extend_from_slice(&canon_tiff);
    let canon_jpg = synthetic::build_minimal_jpeg(16, 8, &[(0xE1, &canon_app1)], &[]);
    let canon_rep = inspect(&canon_jpg, &limits, &InspectOptions::default()).unwrap();
    assert!(canon_rep.forensics.has_exif);
    assert_eq!(canon_rep.forensics.exif_orientation, 1);
    assert_eq!(
        (canon_rep.forensics.oriented_width, canon_rep.forensics.oriented_height),
        (16, 8)
    );
    let canon_clean = design_clean(&canon_jpg, &limits).unwrap();
    assert_eq!((canon_clean.width, canon_clean.height), (16, 8));

    // 2. Kodak ProBack.jpg layout:
    //    endian=MM, magic=42, IFD0 off=8 (14 tags, orient=6) -> IFD1 off=182 (14 tags, orient=3) -> next=0,
    //    plus shared ExifIFD pointer (DAG) in both IFD0 and IFD1, an XMP APP1, and a secondary EXIF APP1.
    let mut kodak_tiff = Vec::with_capacity(1024);
    kodak_tiff.extend_from_slice(b"MM");
    kodak_tiff.extend_from_slice(&42u16.to_be_bytes());
    kodak_tiff.extend_from_slice(&8u32.to_be_bytes()); // IFD0 offset = 8
    kodak_tiff.extend_from_slice(&14u16.to_be_bytes()); // 14 tags in IFD0
    for i in 0..12u16 {
        push_tiff_short_entry(&mut kodak_tiff, false, 0x0100 + i, 1);
    }
    push_tiff_short_entry(&mut kodak_tiff, false, 0x0112, 6); // Primary IFD0 Orientation = 6
    push_tiff_entry(&mut kodak_tiff, false, 0x8769, 4, 1, 500); // ExifIFD -> offset 500
    assert_eq!(kodak_tiff.len(), 178);
    kodak_tiff.extend_from_slice(&182u32.to_be_bytes()); // next_ifd_off = 182
    assert_eq!(kodak_tiff.len(), 182);

    // IFD1 at offset 182 (14 tags, thumbnail Orientation = 3 MUST NOT overwrite IFD0's 6)
    kodak_tiff.extend_from_slice(&14u16.to_be_bytes());
    for i in 0..12u16 {
        push_tiff_short_entry(&mut kodak_tiff, false, 0x0200 + i, 1);
    }
    push_tiff_short_entry(&mut kodak_tiff, false, 0x0112, 3); // Thumbnail IFD1 Orientation = 3
    push_tiff_entry(&mut kodak_tiff, false, 0x8769, 4, 1, 500); // Shared DAG pointer to offset 500
    assert_eq!(kodak_tiff.len(), 352);
    kodak_tiff.extend_from_slice(&0u32.to_be_bytes()); // next_ifd_off = 0
    kodak_tiff.resize(1024, 0);
    // Corrupt/non-zero sub-IFD trailer at offset 500
    kodak_tiff[500..502].copy_from_slice(&1000u16.to_be_bytes()); // > MAX_IFD_ENTRIES if walked

    assert_eq!(exif::parse_tiff_orientation(&kodak_tiff), Ok(6));

    let mut kodak_app1 = b"Exif\0\0".to_vec();
    kodak_app1.extend_from_slice(&kodak_tiff);
    let xmp_app1 = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>";
    let mut secondary_exif_app1 = b"Exif\0\0".to_vec();
    secondary_exif_app1.extend_from_slice(&synthetic::build_tiff_exif(8, false));

    let kodak_jpg = synthetic::build_minimal_jpeg(
        16,
        8,
        &[
            (0xE1, xmp_app1),
            (0xE1, &kodak_app1),
            (0xE1, &secondary_exif_app1),
        ],
        &[],
    );
    let kodak_rep = inspect(&kodak_jpg, &limits, &InspectOptions::default()).unwrap();
    assert!(kodak_rep.forensics.has_exif);
    assert_eq!(kodak_rep.forensics.exif_orientation, 6);
    assert_eq!(
        (kodak_rep.forensics.oriented_width, kodak_rep.forensics.oriented_height),
        (8, 16)
    );
    let kodak_clean = design_clean(&kodak_jpg, &limits).unwrap();
    assert_eq!((kodak_clean.width, kodak_clean.height), (8, 16));

    // 3. Genuine two-hop primary IFD cycle (IFD0 off=8 -> IFD1 off=26 -> IFD0 off=8) MUST fail closed.
    let mut two_hop_cycle = Vec::new();
    two_hop_cycle.extend_from_slice(b"MM");
    two_hop_cycle.extend_from_slice(&42u16.to_be_bytes());
    two_hop_cycle.extend_from_slice(&8u32.to_be_bytes()); // IFD0 = 8
    two_hop_cycle.extend_from_slice(&1u16.to_be_bytes()); // 1 tag
    push_tiff_short_entry(&mut two_hop_cycle, false, 0x0112, 1);
    two_hop_cycle.extend_from_slice(&26u32.to_be_bytes()); // next_ifd = 26
    assert_eq!(two_hop_cycle.len(), 26);
    two_hop_cycle.extend_from_slice(&1u16.to_be_bytes()); // IFD1 at 26: 1 tag
    push_tiff_short_entry(&mut two_hop_cycle, false, 0x0112, 1);
    two_hop_cycle.extend_from_slice(&8u32.to_be_bytes()); // cycle back to IFD0 (8)

    assert_eq!(
        exif::parse_tiff_orientation(&two_hop_cycle),
        Err(MvfError::ExifCycle)
    );
    let mut cycle_app1 = b"Exif\0\0".to_vec();
    cycle_app1.extend_from_slice(&two_hop_cycle);
    let cycle_jpg = synthetic::build_minimal_jpeg(8, 8, &[(0xE1, &cycle_app1)], &[]);
    assert_eq!(
        inspect(&cycle_jpg, &limits, &InspectOptions::default()).unwrap_err(),
        MvfError::ExifCycle
    );
}
