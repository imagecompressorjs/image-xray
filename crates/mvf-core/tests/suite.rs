use mvf_core::{
    ai_safe_export, clean_raw_pixels, decode, design_clean, exif, inspect, preflight, stage0,
    synthetic, AiSafeOptions, CleanMode, ColorConflict, FindingSeverity, ImageFormat,
    InspectOptions, LimitsConfig, MvfError, PreflightOptions, RawCleanOptions, SCHEMA_VERSION,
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
    assert_eq!(rep.schema_version, SCHEMA_VERSION);
    assert_eq!(rep.structural.trailing_bytes, 256);
    assert!(rep.structural.metadata.trailing_bytes);
    assert!(rep
        .findings
        .iter()
        .any(|f| f.code == "TRAILING_BYTES" && f.severity == FindingSeverity::Warn));

    let dc = design_clean(&png, &limits).unwrap();
    assert!(dc
        .report
        .sanitization
        .as_ref()
        .unwrap()
        .removed_categories
        .contains(&"trailing_bytes".to_string()));
    let dc_rep = inspect(&dc.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(dc_rep.structural.trailing_bytes, 0);

    let ai = ai_safe_export(&png, &limits, &AiSafeOptions::default()).unwrap();
    let ai_rep = inspect(&ai.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(ai_rep.structural.trailing_bytes, 0);

    // JPEG trailing bytes
    let jpg = synthetic::jpeg_trailing_bytes();
    let jrep = inspect(&jpg, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(jrep.structural.trailing_bytes, 256);

    let jdc = design_clean(&jpg, &limits).unwrap();
    let jdc_rep = inspect(&jdc.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(jdc_rep.structural.trailing_bytes, 0);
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
    assert!(rep.structural.has_plte_trns);
    let px = rep.pixel_inspection.as_ref().unwrap();
    assert_eq!(px.zero_alpha_pixel_count, 15);
    assert_eq!(px.zero_alpha_non_uniform_rgb_count, 15);
    assert!((px.zero_alpha_non_uniform_rgb_pct - 100.0).abs() < 1e-6);
    assert!(rep
        .findings
        .iter()
        .any(|f| f.code == "HIDDEN_ALPHA_RGB" && f.severity == FindingSeverity::Warn));
    // Raw RGB X-Ray buffer must expose the hidden palette RGB (250, 12, 99) at pixel (3, 3)
    let raw = &px.buffers.as_ref().unwrap().raw_rgb_alpha_stripped;
    let far_off = (3 * 4 + 3) * 3;
    assert_eq!(&raw[far_off..far_off + 3], &[250, 12, 99]);

    // design_clean must convert to canonical Color Type 6 RGBA and scrub distance>=3 pixel (3,3) to (0,0,0,0)
    let cleaned = design_clean(&plte_png, &limits).unwrap();
    assert!(cleaned.has_alpha);
    assert!(cleaned
        .report
        .sanitization
        .as_ref()
        .unwrap()
        .removed_categories
        .contains(&"hidden_alpha_rgb".to_string()));
    let cleaned_rep = inspect(&cleaned.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert_eq!(cleaned_rep.structural.color_type, Some(6));
    let (rgba, _, _) = decode_clean_rgba(&cleaned.png_bytes);
    let far_rgba = (3 * 4 + 3) * 4;
    assert_eq!(&rgba[far_rgba..far_rgba + 4], &[0, 0, 0, 0]);
    // Distance-1 neighbor (1, 0) should receive bled RGB from opaque pixel (0, 0) = (20, 180, 160), NOT (250, 12, 99)
    let d1_off = 4;
    assert_eq!(&rgba[d1_off..d1_off + 4], &[20, 180, 160, 0]);

    // 2. Color Type 2: RGB + single-key tRNS
    let rgb_trns_png = synthetic::png_rgb_trns_hidden_rgb();
    let rep2 = inspect(&rgb_trns_png, &limits, &opts).unwrap();
    assert!(rep2.structural.has_trns);
    assert!(!rep2.structural.has_plte_trns);
    let px2 = rep2.pixel_inspection.as_ref().unwrap();
    assert_eq!(px2.zero_alpha_pixel_count, 15);
    assert_eq!(px2.zero_alpha_non_uniform_rgb_count, 15);
    let raw2 = &px2.buffers.as_ref().unwrap().raw_rgb_alpha_stripped;
    assert_eq!(&raw2[far_off..far_off + 3], &[17, 222, 88]);

    let cleaned2 = design_clean(&rgb_trns_png, &limits).unwrap();
    let (rgba2, _, _) = decode_clean_rgba(&cleaned2.png_bytes);
    assert_eq!(&rgba2[far_rgba..far_rgba + 4], &[0, 0, 0, 0]);
    assert_eq!(&rgba2[d1_off..d1_off + 4], &[200, 40, 30, 0]);

    // 3. Color Type 0: Grayscale 8-bit + 2-byte BE single-key tRNS
    let gray_trns_png = synthetic::png_gray_trns_hidden();
    let rep3 = inspect(&gray_trns_png, &limits, &opts).unwrap();
    assert!(rep3.structural.has_trns);
    let px3 = rep3.pixel_inspection.as_ref().unwrap();
    assert_eq!(px3.zero_alpha_pixel_count, 15);
    assert_eq!(px3.zero_alpha_non_uniform_rgb_count, 15);
    let raw3 = &px3.buffers.as_ref().unwrap().raw_rgb_alpha_stripped;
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
    assert!(rep_pq.structural.has_hdr_cicp);
    assert_eq!(rep_pq.structural.cicp.unwrap().transfer_characteristics, 16);
    assert!(rep_pq
        .findings
        .iter()
        .any(|f| f.code == "UNSUPPORTED_HDR_TRANSFER" && f.severity == FindingSeverity::Reject));
    assert_eq!(
        design_clean(&pq, &limits).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 16 }
    );
    assert_eq!(
        ai_safe_export(&pq, &limits, &AiSafeOptions::default()).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 16 }
    );
    assert_eq!(
        clean_raw_pixels(&pq, &limits, &RawCleanOptions::default()).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 16 }
    );

    // HLG (transfer = 18)
    let hlg = synthetic::png_cicp_hdr_hlg();
    let rep_hlg = inspect(&hlg, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_hlg.structural.has_hdr_cicp);
    assert_eq!(rep_hlg.structural.cicp.unwrap().transfer_characteristics, 18);
    assert_eq!(
        design_clean(&hlg, &limits).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 18 }
    );
    assert_eq!(
        ai_safe_export(&hlg, &limits, &AiSafeOptions::default()).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 18 }
    );
    assert_eq!(
        clean_raw_pixels(&hlg, &limits, &RawCleanOptions::default()).unwrap_err(),
        MvfError::UnsupportedHdrTransfer { transfer: 18 }
    );

    // Embedded ICC v4 cicp tag with PQ (transfer = 16)
    let icc_pq = synthetic::png_icc_with_hdr_cicp();
    let rep_icc_pq = inspect(&icc_pq, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_icc_pq.structural.has_hdr_cicp);
    assert_eq!(
        rep_icc_pq.structural.icc_cicp.unwrap().transfer_characteristics,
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
        rep_benign.structural.color_conflicts.is_empty(),
        "benign sRGB fallback must not be flagged: {:?}",
        rep_benign.structural.color_conflicts
    );

    // iCCP + sRGB -> MUST flag IccpWithSrgb
    let iccp_srgb = synthetic::png_conflict_iccp_srgb();
    let rep_iccp_srgb = inspect(&iccp_srgb, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_iccp_srgb
        .structural
        .color_conflicts
        .contains(&ColorConflict::IccpWithSrgb));
    assert!(rep_iccp_srgb
        .findings
        .iter()
        .any(|f| f.code == "CONFLICTING_COLOR_CHUNKS" && f.severity == FindingSeverity::Warn));

    // sRGB + gAMA 100000 -> MUST flag SrgbWithNonCanonicalGama
    let bad_gama = synthetic::png_conflict_srgb_bad_gama();
    let rep_bad_gama = inspect(&bad_gama, &limits, &InspectOptions::default()).unwrap();
    assert!(rep_bad_gama
        .structural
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
    assert_eq!(rep.structural.raw_width, 16);
    assert_eq!(rep.structural.raw_height, 8);
    assert_eq!(rep.structural.exif_orientation, 6);
    assert_eq!(rep.structural.width, 8);
    assert_eq!(rep.structural.height, 16);
    assert_eq!(rep.structural.trailing_bytes, 0);
    assert!(rep
        .findings
        .iter()
        .any(|f| f.code == "EXIF_ORIENTATION" && f.severity == FindingSeverity::Info));

    let dc = design_clean(&jpg_orient6, &limits).unwrap();
    assert_eq!((dc.width, dc.height), (8, 16));
    assert!(dc.report.sanitization.as_ref().unwrap().exif_applied);

    // Valid PNG eXIf Orientation = 6 (6x4 -> 4x6)
    let png_orient6 = synthetic::png_exif_orientation_6();
    let dc_png = design_clean(&png_orient6, &limits).unwrap();
    assert_eq!((dc_png.width, dc_png.height), (4, 6));
    assert!(dc_png.report.sanitization.as_ref().unwrap().exif_applied);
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
    let file_err = inspect(&sample_png, &tiny_limits, &InspectOptions::default()).unwrap_err();
    assert_eq!(
        file_err,
        MvfError::FileTooLarge {
            size: sample_png.len(),
            limit: 64,
        }
    );
    assert_eq!(file_err.code(), "FILE_TOO_LARGE");

    // 100-scan progressive JPEG
    let prog = synthetic::jpeg_100_scans_progressive();
    let prog_err = inspect(&prog, &limits, &InspectOptions::default()).unwrap_err();
    assert!(matches!(
        prog_err,
        MvfError::ProgressiveScanLimitExceeded { .. }
    ));
    assert_eq!(prog_err.code(), "PROGRESSIVE_SCAN_LIMIT");

    // 1-byte IDAT chunk flood (>16 chunks, <1024 B/chunk)
    let flood = synthetic::png_idat_1byte_flood();
    let flood_err = inspect(&flood, &limits, &InspectOptions::default()).unwrap_err();
    assert!(matches!(flood_err, MvfError::IdatFlood { .. }));
    assert_eq!(flood_err.code(), "IDAT_FLOOD");

    // Pixel bomb header (5000x5000 = 25 MP > 16 MP)
    let pbomb = synthetic::png_pixel_bomb_header();
    let pbomb_err = inspect(&pbomb, &limits, &InspectOptions::default()).unwrap_err();
    assert!(matches!(
        pbomb_err,
        MvfError::PixelsExceeded {
            pixels: 25_000_000,
            ..
        }
    ));
    assert_eq!(pbomb_err.code(), "PIXELS_EXCEEDED");

    // Inflate bomb (IDAT expands beyond exact expected raw scanline bytes)
    let ibomb = synthetic::png_inflate_bomb();
    let ibomb_err = inspect(&ibomb, &limits, &InspectOptions::default()).unwrap_err();
    assert!(matches!(ibomb_err, MvfError::DecompressionBomb { .. }));
    assert_eq!(ibomb_err.code(), "DECOMPRESSION_BOMB");

    // Invalid CRC-32 emits stable code PNG_CRC_FAIL
    let bad_crc = synthetic::png_invalid_crc();
    let crc_err = preflight(&bad_crc, &limits, &PreflightOptions::default()).unwrap_err();
    assert!(matches!(crc_err, MvfError::InvalidCrc { .. }));
    assert_eq!(crc_err.code(), "PNG_CRC_FAIL");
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
    assert_eq!(dc1_rep.structural.phys, dc1.preserved_phys);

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
    assert!(ai1.report.sanitization.as_ref().unwrap().downscaled);
    let ai1_rep = inspect(&ai1.png_bytes, &limits, &InspectOptions::default()).unwrap();
    assert!(ai1_rep.structural.phys.is_none());
    assert_eq!(ai1_rep.structural.color_type, Some(2));
    assert_eq!(ai1_rep.structural.ancillary_chunk_count, 0);

    // Pass 2 hits strict short-circuit (6 <= 6) and emits bit-exact identical PNG
    let ai2 = ai_safe_export(&ai1.png_bytes, &limits, &ai_opts).unwrap();
    assert!(!ai2.report.sanitization.as_ref().unwrap().downscaled);
    assert_eq!(
        ai1.png_bytes, ai2.png_bytes,
        "ai_safe_export must be bit-exact idempotent"
    );

    // 3. Non-sRGB ICC profile bake + bit-exact idempotence (Pass 1 bakes AdobeRGB -> sRGB; Pass 2 is untagged identity)
    let icc_png = synthetic::png_non_srgb_icc();
    let icc_rep = inspect(&icc_png, &limits, &InspectOptions::default()).unwrap();
    assert!(icc_rep.structural.has_iccp);
    assert!(icc_rep.structural.has_non_srgb_icc);
    assert!(icc_rep
        .findings
        .iter()
        .any(|f| f.code == "NON_SRGB_ICC" && f.severity == FindingSeverity::Info));

    let icc_dc1 = design_clean(&icc_png, &limits).unwrap();
    assert!(icc_dc1
        .report
        .sanitization
        .as_ref()
        .unwrap()
        .color_normalized_to_srgb);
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
    assert!(canon_rep.structural.metadata.exif);
    assert!(!canon_rep.structural.metadata.embedded_thumbnail);
    assert_eq!(canon_rep.structural.exif_orientation, 1);
    assert_eq!((canon_rep.structural.width, canon_rep.structural.height), (16, 8));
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
    assert!(kodak_rep.structural.metadata.exif);
    assert!(kodak_rep.structural.metadata.xmp_or_iptc);
    assert!(kodak_rep.structural.metadata.embedded_thumbnail);
    assert_eq!(kodak_rep.structural.exif_orientation, 6);
    assert_eq!((kodak_rep.structural.width, kodak_rep.structural.height), (8, 16));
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

#[test]
fn test_preflight_zero_decode_report_and_resource_estimates() {
    let limits = LimitsConfig::default();
    let png = synthetic::png_with_valid_phys();
    let rep = preflight(&png, &limits, &PreflightOptions::default()).unwrap();

    assert_eq!(rep.schema_version, "1.2.0");
    assert_eq!(rep.structural.format, ImageFormat::Png);
    assert_eq!((rep.structural.width, rep.structural.height), (8, 8));
    assert!(rep.pixel_inspection.is_none());
    assert!(rep.sanitization.is_none());

    let res = rep.structural.resources;
    assert_eq!(res.pixel_count, 64);
    assert_eq!(res.decoded_rgb_bytes, 64 * 3);
    assert_eq!(res.decoded_rgba_bytes, 64 * 4);
    assert_eq!(res.estimated_peak_bytes, png.len() as u64 + 64 * 4 * 4);

    // APNG and JPEG MPF header findings in zero-decode preflight
    let apng_rep = preflight(
        &synthetic::png_apng_marker(),
        &limits,
        &PreflightOptions::default(),
    )
    .unwrap();
    assert!(apng_rep.structural.has_apng);
    assert!(apng_rep.structural.metadata.apng);
    assert!(apng_rep
        .findings
        .iter()
        .any(|f| f.code == "APNG_DETECTED" && f.severity == FindingSeverity::Warn));

    let mpf_rep = preflight(
        &synthetic::jpeg_mpf_marker(),
        &limits,
        &PreflightOptions::default(),
    )
    .unwrap();
    assert!(mpf_rep.structural.has_mpf);
    assert!(mpf_rep.structural.metadata.mpf);
    assert!(mpf_rep
        .findings
        .iter()
        .any(|f| f.code == "JPEG_MPF_DETECTED" && f.severity == FindingSeverity::Warn));
}

#[test]
fn test_unsupported_format_magic_sniffing_webp_gif_pdf_svg() {
    let limits = LimitsConfig::default();
    let opts = PreflightOptions::default();

    let webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ";
    let err_webp = preflight(webp, &limits, &opts).unwrap_err();
    assert_eq!(
        err_webp,
        MvfError::UnsupportedFormat {
            detected: "webp".to_string()
        }
    );
    assert_eq!(err_webp.code(), "UNSUPPORTED_FORMAT");

    let gif87 = b"GIF87a\x01\x00\x01\x00\x00\x00\x00;";
    assert_eq!(
        preflight(gif87, &limits, &opts).unwrap_err(),
        MvfError::UnsupportedFormat {
            detected: "gif".to_string()
        }
    );

    let gif89 = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";
    assert_eq!(
        preflight(gif89, &limits, &opts).unwrap_err(),
        MvfError::UnsupportedFormat {
            detected: "gif".to_string()
        }
    );

    let pdf = b"%PDF-1.7\n%binary\n";
    assert_eq!(
        preflight(pdf, &limits, &opts).unwrap_err(),
        MvfError::UnsupportedFormat {
            detected: "pdf".to_string()
        }
    );

    let svg_direct = b"\xEF\xBB\xBF  \n\t<SVG xmlns=\"http://www.w3.org/2000/svg\"></SVG>";
    assert_eq!(
        preflight(svg_direct, &limits, &opts).unwrap_err(),
        MvfError::UnsupportedFormat {
            detected: "svg".to_string()
        }
    );

    let svg_xml = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- comment -->\n<svg viewBox=\"0 0 10 10\"/>";
    assert_eq!(
        preflight(svg_xml, &limits, &opts).unwrap_err(),
        MvfError::UnsupportedFormat {
            detected: "svg".to_string()
        }
    );
}

#[test]
fn test_format_mismatch_warning_on_mime_and_extension() {
    let limits = LimitsConfig::default();
    let png = synthetic::png_benign_srgb_gama();

    // PNG bytes claiming JPEG MIME and .jpg filename -> warn FORMAT_MISMATCH, do not reject
    let mismatch_rep = preflight(
        &png,
        &limits,
        &PreflightOptions {
            expected_mime: Some("image/jpeg".to_string()),
            filename: Some("misnamed.JPG".to_string()),
        },
    )
    .unwrap();
    assert!(mismatch_rep
        .findings
        .iter()
        .any(|f| f.code == "FORMAT_MISMATCH" && f.severity == FindingSeverity::Warn));

    // Matching MIME and extension -> no FORMAT_MISMATCH
    let match_rep = preflight(
        &png,
        &limits,
        &PreflightOptions {
            expected_mime: Some("image/png".to_string()),
            filename: Some("valid.PNG".to_string()),
        },
    )
    .unwrap();
    assert!(!match_rep
        .findings
        .iter()
        .any(|f| f.code == "FORMAT_MISMATCH"));

    // JPEG bytes with .png extension -> warn FORMAT_MISMATCH
    let jpg = synthetic::jpeg_trailing_bytes();
    let jpg_mismatch = preflight(
        &jpg,
        &limits,
        &PreflightOptions {
            expected_mime: None,
            filename: Some("actually_jpeg.png".to_string()),
        },
    )
    .unwrap();
    assert!(jpg_mismatch
        .findings
        .iter()
        .any(|f| f.code == "FORMAT_MISMATCH" && f.severity == FindingSeverity::Warn));
}

#[test]
fn test_extended_limits_max_width_max_height_and_estimated_memory() {
    let png = synthetic::png_exif_orientation_6(); // raw 6x4

    // Enforce max_width
    let width_limits = LimitsConfig {
        max_width: Some(4),
        ..LimitsConfig::default()
    };
    let w_err = preflight(&png, &width_limits, &PreflightOptions::default()).unwrap_err();
    assert!(matches!(
        w_err,
        MvfError::DimensionsExceeded {
            width: 6,
            height: 4,
            limit: 4
        }
    ));
    assert_eq!(w_err.code(), "DIM_EXCEEDED");

    // Enforce max_height
    let height_limits = LimitsConfig {
        max_height: Some(3),
        ..LimitsConfig::default()
    };
    let h_err = preflight(&png, &height_limits, &PreflightOptions::default()).unwrap_err();
    assert!(matches!(
        h_err,
        MvfError::DimensionsExceeded {
            width: 6,
            height: 4,
            limit: 3
        }
    ));
    assert_eq!(h_err.code(), "DIM_EXCEEDED");

    // Enforce max_estimated_peak_bytes before any pixel decode
    let mem_limits = LimitsConfig {
        max_estimated_peak_bytes: Some(128),
        ..LimitsConfig::default()
    };
    let m_err = preflight(&png, &mem_limits, &PreflightOptions::default()).unwrap_err();
    assert!(matches!(
        m_err,
        MvfError::EstimatedMemoryExceeded { limit: 128, .. }
    ));
    assert_eq!(m_err.code(), "ESTIMATED_MEMORY_EXCEEDED");
}

#[test]
fn test_header_only_privacy_detection_gps_xmp_iptc_and_thumbnails() {
    let limits = LimitsConfig::default();

    // 1. TIFF with IFD0 tag 0x8825 (GPSInfoIFDPointer) pointing to corrupt/cyclic bytes:
    //    Stage 0 must flag metadata.gps = true WITHOUT walking the GPS sub-IFD.
    let mut gps_tiff = Vec::with_capacity(256);
    gps_tiff.extend_from_slice(b"II");
    gps_tiff.extend_from_slice(&42u16.to_le_bytes());
    gps_tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 = 8
    gps_tiff.extend_from_slice(&2u16.to_le_bytes()); // 2 entries
    push_tiff_short_entry(&mut gps_tiff, true, 0x0112, 1); // Orientation = 1 (must NOT break loop early!)
    push_tiff_entry(&mut gps_tiff, true, 0x8825, 4, 1, 100); // GPSInfoIFDPointer -> offset 100
    gps_tiff.extend_from_slice(&0u32.to_le_bytes()); // next_ifd = 0
    gps_tiff.resize(256, 0xFF);
    // Write a self-looping fake IFD at offset 100 to verify GPS sub-IFD is never traversed
    gps_tiff[100..102].copy_from_slice(&1u16.to_le_bytes());
    gps_tiff[114..118].copy_from_slice(&100u32.to_le_bytes());

    let mut gps_app1 = b"Exif\0\0".to_vec();
    gps_app1.extend_from_slice(&gps_tiff);
    let gps_jpg = synthetic::build_minimal_jpeg(8, 8, &[(0xE1, &gps_app1)], &[]);

    let gps_rep = preflight(&gps_jpg, &limits, &PreflightOptions::default()).unwrap();
    assert!(gps_rep.structural.metadata.exif);
    assert!(gps_rep.structural.metadata.gps);
    assert!(gps_rep
        .findings
        .iter()
        .any(|f| f.code == "PRIVACY_METADATA_PRESENT" && f.severity == FindingSeverity::Info));

    let gps_raw = clean_raw_pixels(&gps_jpg, &limits, &RawCleanOptions::default()).unwrap();
    let removed = &gps_raw.report.sanitization.as_ref().unwrap().removed_categories;
    assert!(removed.contains(&"exif".to_string()));
    assert!(removed.contains(&"gps".to_string()));

    // 2. PNG with compressed iTXt keyword "XML:com.adobe.xmp" and invalid zlib payload:
    //    Stage 0 must detect xmp_or_iptc + text_chunks with ZERO zlib inflation.
    let ihdr = synthetic::make_ihdr(4, 4, 8, 2);
    let rgb = vec![100u8; 4 * 4 * 3];
    let idat = synthetic::compress_unfiltered_rows(&rgb, 12, 4);
    let mut itxt = b"XML:com.adobe.xmp\0".to_vec();
    itxt.push(1); // compression flag = compressed
    itxt.push(0); // compression method = 0
    itxt.push(0); // empty language tag NUL
    itxt.push(0); // empty translated keyword NUL
    itxt.extend_from_slice(b"NOT_VALID_ZLIB_BYTES");
    let xmp_png = synthetic::build_raw_png(
        &[
            (b"IHDR", &ihdr),
            (b"iTXt", &itxt),
            (b"IDAT", &idat),
            (b"IEND", &[]),
        ],
        &[],
    );
    let xmp_rep = preflight(&xmp_png, &limits, &PreflightOptions::default()).unwrap();
    assert!(xmp_rep.structural.metadata.xmp_or_iptc);
    assert!(xmp_rep.structural.metadata.text_chunks);
    assert!(xmp_rep
        .findings
        .iter()
        .any(|f| f.code == "PRIVACY_METADATA_PRESENT" && f.severity == FindingSeverity::Info));

    // 3. JPEG with APP0 JFIF thumbnail dims (2x2), APP13 Photoshop 3.0 IPTC, and COM comment
    let mut jfif = Vec::new();
    jfif.extend_from_slice(b"JFIF\0");
    jfif.extend_from_slice(&[1, 1, 0, 0, 1, 0, 1]); // ver 1.1, units=0, density 1x1
    jfif.push(2); // Xthumbnail = 2
    jfif.push(2); // Ythumbnail = 2
    jfif.extend_from_slice(&[0u8; 2 * 2 * 3]); // thumbnail RGB bytes
    let iptc = b"Photoshop 3.0\08BIM\x04\x04";
    let comment = b"Camera comment";
    let meta_jpg = synthetic::build_minimal_jpeg(
        8,
        8,
        &[(0xE0, &jfif), (0xED, iptc), (0xFE, comment)],
        &[],
    );
    let meta_rep = preflight(&meta_jpg, &limits, &PreflightOptions::default()).unwrap();
    assert!(meta_rep.structural.metadata.embedded_thumbnail);
    assert!(meta_rep.structural.metadata.xmp_or_iptc);
    assert!(meta_rep.structural.metadata.text_chunks);
    assert!(meta_rep
        .findings
        .iter()
        .any(|f| f.code == "PRIVACY_METADATA_PRESENT" && f.severity == FindingSeverity::Info));
}

#[test]
fn test_clean_raw_pixels_design_clean_ai_safe_and_alpha_weighted_downscale() {
    let limits = LimitsConfig::default();

    // 1. DesignClean on transparent PNG -> 4-channel straight RGBA, no PNG encoding
    let phys_png = synthetic::png_with_valid_phys();
    let raw_dc = clean_raw_pixels(
        &phys_png,
        &limits,
        &RawCleanOptions {
            mode: CleanMode::DesignClean,
            max_long_edge: None,
            background_rgb: [255, 255, 255],
        },
    )
    .unwrap();
    assert_eq!((raw_dc.width, raw_dc.height), (8, 8));
    assert_eq!(raw_dc.channels, 4);
    assert_eq!(raw_dc.stride, 8 * 4);
    assert_eq!(raw_dc.alpha_mode, "straight");
    assert_eq!(raw_dc.color_space, "sRGB");
    assert!(!raw_dc.exif_applied);
    assert_eq!(raw_dc.pixels.len(), 8 * 8 * 4);
    let san_dc = raw_dc.report.sanitization.as_ref().unwrap();
    assert_eq!(san_dc.mode, "design_clean");
    assert!(!san_dc.downscaled);
    assert!(san_dc
        .removed_categories
        .contains(&"hidden_alpha_rgb".to_string()));

    // 2. DesignClean on fully opaque PNG -> packed to 3-channel opaque RGB
    let opaque_png = synthetic::png_benign_srgb_gama();
    let raw_opaque = clean_raw_pixels(&opaque_png, &limits, &RawCleanOptions::default()).unwrap();
    assert_eq!((raw_opaque.width, raw_opaque.height), (4, 4));
    assert_eq!(raw_opaque.channels, 3);
    assert_eq!(raw_opaque.stride, 4 * 3);
    assert_eq!(raw_opaque.alpha_mode, "opaque");
    assert_eq!(raw_opaque.pixels.len(), 4 * 4 * 3);

    // 3. Alpha-weighted exact integer area-averaging downscale for RGBA (8x4 -> 4x2):
    //    Columns 0..3 = opaque red (255, 0, 0, 255)
    //    Column 3 = transparent hidden cyan (0, 255, 255, 0) -> shares destination x=1 with column 2 (opaque red)!
    //    Columns 4..8 = transparent hidden cyan (0, 255, 255, 0)
    //    Without alpha-weighting, x=1 would be contaminated by cyan (128, 128, 128, 128).
    //    With alpha-weighted averaging, x=1 MUST have pure red RGB (255, 0, 0) with alpha ~ 128.
    let w = 8usize;
    let h = 4usize;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let off = (y * w + x) * 4;
            if x < 3 {
                rgba[off..off + 4].copy_from_slice(&[255, 0, 0, 255]);
            } else {
                rgba[off..off + 4].copy_from_slice(&[0, 255, 255, 0]);
            }
        }
    }
    let ihdr = synthetic::make_ihdr(w as u32, h as u32, 8, 6);
    let idat = synthetic::compress_unfiltered_rows(&rgba, w * 4, h);
    let edge_png =
        synthetic::build_raw_png(&[(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &[])], &[]);

    let raw_down = clean_raw_pixels(
        &edge_png,
        &limits,
        &RawCleanOptions {
            mode: CleanMode::DesignClean,
            max_long_edge: Some(4),
            background_rgb: [255, 255, 255],
        },
    )
    .unwrap();
    assert_eq!((raw_down.width, raw_down.height), (4, 2));
    assert_eq!(raw_down.channels, 4);
    assert_eq!(raw_down.alpha_mode, "straight");
    assert!(raw_down.report.sanitization.as_ref().unwrap().downscaled);

    // Pixel (0, 0): fully opaque red (255, 0, 0, 255)
    assert_eq!(&raw_down.pixels[0..4], &[255, 0, 0, 255]);
    // Pixel (1, 0): half opaque red + half transparent cyan -> alpha-weighted RGB MUST be pure red (255, 0, 0), alpha = 128
    assert_eq!(&raw_down.pixels[4..8], &[255, 0, 0, 128]);
    // Pixel (2, 0) & (3, 0): distance 1 and 2 from visible (1, 0) -> alpha == 0 with bled red RGB (255, 0, 0, 0), never cyan!
    assert_eq!(&raw_down.pixels[8..12], &[255, 0, 0, 0]);
    assert_eq!(&raw_down.pixels[12..16], &[255, 0, 0, 0]);

    // Short-circuit no-op when max_long_edge >= max(w, h)
    let raw_noop = clean_raw_pixels(
        &edge_png,
        &limits,
        &RawCleanOptions {
            mode: CleanMode::DesignClean,
            max_long_edge: Some(16),
            background_rgb: [255, 255, 255],
        },
    )
    .unwrap();
    assert_eq!((raw_noop.width, raw_noop.height), (8, 4));
    assert!(!raw_noop.report.sanitization.as_ref().unwrap().downscaled);

    // 4. AiSafeExport with custom background_rgb + max_long_edge -> 3-channel opaque RGB
    let raw_ai = clean_raw_pixels(
        &edge_png,
        &limits,
        &RawCleanOptions {
            mode: CleanMode::AiSafeExport,
            max_long_edge: Some(4),
            background_rgb: [10, 20, 30],
        },
    )
    .unwrap();
    assert_eq!((raw_ai.width, raw_ai.height), (4, 2));
    assert_eq!(raw_ai.channels, 3);
    assert_eq!(raw_ai.stride, 4 * 3);
    assert_eq!(raw_ai.alpha_mode, "opaque");
    assert_eq!(raw_ai.color_space, "sRGB");
    assert!(raw_ai.report.sanitization.as_ref().unwrap().downscaled);
    assert_eq!(
        raw_ai.report.sanitization.as_ref().unwrap().mode,
        "ai_safe_export"
    );
    // Pixel (3, 0) was completely transparent -> flattened to background_rgb [10, 20, 30]
    assert_eq!(&raw_ai.pixels[9..12], &[10, 20, 30]);
}

/// Brute-force v1.2.0 reference implementation of `design_clean_scrub_and_bleed` used exclusively
/// to verify 100% bit-for-bit equivalence of the v1.2.1 active-row/border optimizations.
fn naive_reference_scrub_and_bleed(rgba: &[u8], width: u32, height: u32) -> (Vec<u8>, bool) {
    let w = width as usize;
    let h = height as usize;
    let n = w * h;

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

    if !any_non_opaque {
        let mut rgb = vec![0u8; n * 3];
        for (px, dst) in buf0.chunks_exact(4).zip(rgb.chunks_exact_mut(3)) {
            dst[0] = px[0];
            dst[1] = px[1];
            dst[2] = px[2];
        }
        return (rgb, false);
    }

    if !any_zero_alpha {
        return (buf0, true);
    }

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

#[test]
fn test_2px_edge_bleed_matches_naive_reference_bit_for_bit() {
    let assert_same = |label: &str, w: u32, h: u32, rgba: &[u8]| {
        let fast = mvf_core::transform::design_clean_scrub_and_bleed(rgba, w, h);
        let naive = naive_reference_scrub_and_bleed(rgba, w, h);
        assert_eq!(
            fast.1, naive.1,
            "{}: has_alpha flag mismatch (fast={}, naive={})",
            label, fast.1, naive.1
        );
        assert_eq!(
            fast.0, naive.0,
            "{}: pixel bytes diverge from naive reference",
            label
        );
    };

    // 1. 1x1 geometries: opaque, semi-transparent, transparent with hidden RGB
    assert_same("1x1_opaque", 1, 1, &[12, 34, 56, 255]);
    assert_same("1x1_semi", 1, 1, &[12, 34, 56, 128]);
    assert_same("1x1_transparent", 1, 1, &[240, 120, 60, 0]);

    // 2. 1x7 vertical strip with mixed visible and transparent pixels
    let mut strip_v = vec![0u8; 7 * 4];
    for y in 0..7 {
        strip_v[y * 4..y * 4 + 4].copy_from_slice(&[200, (y * 30) as u8, 99, 0]);
    }
    strip_v[0..4].copy_from_slice(&[250, 10, 20, 255]);
    strip_v[4 * 4..4 * 4 + 4].copy_from_slice(&[10, 240, 80, 96]);
    assert_same("1x7_vertical_strip", 1, 7, &strip_v);

    // 3. 7x1 horizontal strip with mixed visible and transparent pixels
    let mut strip_h = vec![0u8; 7 * 4];
    for x in 0..7 {
        strip_h[x * 4..x * 4 + 4].copy_from_slice(&[88, 177, (x * 25) as u8, 0]);
    }
    strip_h[4..8].copy_from_slice(&[30, 60, 250, 200]);
    strip_h[5 * 4..5 * 4 + 4].copy_from_slice(&[210, 190, 40, 255]);
    assert_same("7x1_horizontal_strip", 7, 1, &strip_h);

    // 4. 5x5 single opaque center pixel surrounded by hidden RGB
    let mut center_5x5 = vec![0u8; 25 * 4];
    for (i, px) in center_5x5.chunks_exact_mut(4).enumerate() {
        px.copy_from_slice(&[(i * 9) as u8, 255, 17, 0]);
    }
    center_5x5[(2 * 5 + 2) * 4..(2 * 5 + 2) * 4 + 4].copy_from_slice(&[180, 90, 45, 255]);
    assert_same("5x5_single_center", 5, 5, &center_5x5);

    // 5. 5x5 corner pixel (top-left) and opposite corner (bottom-right)
    let mut corner_5x5 = vec![0u8; 25 * 4];
    for px in corner_5x5.chunks_exact_mut(4) {
        px.copy_from_slice(&[77, 88, 99, 0]);
    }
    corner_5x5[0..4].copy_from_slice(&[255, 20, 10, 255]);
    corner_5x5[(4 * 5 + 4) * 4..(4 * 5 + 4) * 4 + 4].copy_from_slice(&[15, 215, 245, 64]);
    assert_same("5x5_corners", 5, 5, &corner_5x5);

    // 6. All-opaque 8x6
    let mut all_opaque = vec![0u8; 8 * 6 * 4];
    for (i, px) in all_opaque.chunks_exact_mut(4).enumerate() {
        px.copy_from_slice(&[(i * 7) as u8, (i * 13) as u8, (i * 19) as u8, 255]);
    }
    assert_same("8x6_all_opaque", 8, 6, &all_opaque);

    // 7. All-transparent 8x6 with hidden RGB
    let mut all_trans = vec![0u8; 8 * 6 * 4];
    for (i, px) in all_trans.chunks_exact_mut(4).enumerate() {
        px.copy_from_slice(&[(i * 11) as u8, 128, 250, 0]);
    }
    assert_same("8x6_all_transparent", 8, 6, &all_trans);

    // 8. Semi-transparent only (no alpha == 0 pixels)
    let mut semi_only = vec![0u8; 6 * 5 * 4];
    for (i, px) in semi_only.chunks_exact_mut(4).enumerate() {
        px.copy_from_slice(&[(i * 5) as u8, (i * 9) as u8, 200, ((i % 254) + 1) as u8]);
    }
    assert_same("6x5_semi_only", 6, 5, &semi_only);

    // 9. 11x9 with 2-px gap borders, isolated rows, width=2 edge case, and distance >= 3 regions
    let w = 11usize;
    let h = 9usize;
    let mut gap_grid = vec![0u8; w * h * 4];
    for (i, px) in gap_grid.chunks_exact_mut(4).enumerate() {
        px.copy_from_slice(&[222, (i * 3) as u8, 111, 0]);
    }
    // Left island at columns 0..2, rows 1..3
    gap_grid[(1 * w + 0) * 4..(1 * w + 0) * 4 + 4].copy_from_slice(&[240, 30, 10, 255]);
    gap_grid[(1 * w + 1) * 4..(1 * w + 1) * 4 + 4].copy_from_slice(&[200, 50, 20, 140]);
    gap_grid[(2 * w + 1) * 4..(2 * w + 1) * 4 + 4].copy_from_slice(&[180, 70, 30, 80]);
    // Right island separated by a 2-px horizontal gap (columns 2 and 3 are transparent -> col 4 visible)
    gap_grid[(1 * w + 4) * 4..(1 * w + 4) * 4 + 4].copy_from_slice(&[20, 220, 250, 255]);
    gap_grid[(2 * w + 4) * 4..(2 * w + 4) * 4 + 4].copy_from_slice(&[10, 180, 210, 110]);
    // Bottom-right island separated by >= 4 transparent rows/cols
    gap_grid[(8 * w + 10) * 4..(8 * w + 10) * 4 + 4].copy_from_slice(&[90, 255, 60, 190]);
    assert_same("11x9_2px_gap_and_far_regions", w as u32, h as u32, &gap_grid);

    // 10. 2x2 narrow boundary case
    let narrow_2x2: Vec<u8> = vec![
        250, 10, 20, 255, 99, 99, 99, 0,
        88, 88, 88, 0, 77, 77, 77, 0,
    ];
    assert_same("2x2_narrow", 2, 2, &narrow_2x2);
}
