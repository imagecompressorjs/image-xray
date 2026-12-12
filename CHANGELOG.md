# Changelog

All notable changes to `mvf` (`mvf-core`, `mvf-wasm`, `mvf-cli`) are documented in this file.

## [1.2.1] - 2026-12-12

### Added
- **Deterministic WASM `simd128` Build**: Added `.cargo/config.toml` enabling fixed-width `-C target-feature=+simd128` for `wasm32-unknown-unknown` only (no `relaxed-simd`), set `opt-level = 3` for `mvf-core` under `[profile.wasm-release.package.mvf-core]`, and configured `wasm-opt` (`-O3 --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int`) for both `release` and `custom` `wasm-pack` profiles.
- **Realistic JPEG Benchmark Preset & Copy Summary (`docs/bench.html`)**: Added an **8 MP Opaque Photo (3840 x 2160 JPEG)** preset in `bench-worker.js` (deterministic seeded photographic scene encoded via `OffscreenCanvas` at quality `0.85` with a deterministic pure-JS baseline JPEG fallback) and a **Copy Summary** button exporting all completed runs as a Markdown table with browser UA, timestamp, and WASM linear memory note.
- **Security Policy (`SECURITY.md`)**: Added root `SECURITY.md` with supported versions (`1.2.x`), private GitHub Security Advisory reporting instructions, and a 5-business-day acknowledgment window.
- **Bit-Exactness Regression Test**: Added `test_2px_edge_bleed_matches_naive_reference_bit_for_bit` in `crates/mvf-core/tests/suite.rs` verifying the optimized 2-px edge bleed against a brute-force reference implementation across opaque, all-transparent, semi-transparent, narrow (`1x1`, `1x7`, `7x1`, `2x2`), corner, and 2-px boundary patterns.

### Changed
- **Hot-Loop Optimizations (`mvf-core`)**:
  - `transform.rs`: Added zero-work fast paths in `design_clean_scrub_and_bleed` (skipping Step A and Step B completely when `zero_alpha_pixel_count == 0`, and skipping Step B when all pixels have `alpha == 0`), active-row/border bleed skipping via compact row flags (`row_has_alpha`, `row_has_zero`, `row_has_p1`, `row_has_unfilled`), row pre-slicing with horizontal edge splitting (`x == 0`, `1..(w - 1)`, `x == w - 1`), slice-based `chunks_exact` / `chunks_exact_mut` iteration across EXIF orientation baking, pixel inspection, and AI-safe RGB flattening. 100% bit-identical to v1.2.0.
  - `decode.rs`: Added a zero-copy fast path for 8-bit Color Type 6 RGBA PNGs when row stride matches tightly packed RGBA output, and converted pixel-expansion loops to slice-based `chunks_exact` / `chunks_exact_mut` iteration.
- **Clinical Paper & Radiograph Static Site (`docs/`)**: Upgraded `docs/index.html`, `docs/bench.html`, `docs/style.css`, `docs/app.js`, and `docs/image-xray-pipeline.svg` with a Light-first Clinical Paper theme and Dark Radiograph theme toggle (persisted in `localStorage` with zero FOUC), 4-link sticky navigation, Quick Start directly below the live tool, live `0 bytes uploaded` privacy cue, subtle checkerboard dropzone background, one-shot preview scan-line sweep (disabled under `prefers-reduced-motion`), responsive `.table-wrap` containers, and Gate 3B corpus transparency notes.
- **Version Bump**: Bumped workspace crate versions (`mvf-core`, `mvf-wasm`, `mvf-cli`) to `1.2.1`. Report `schema_version` remains `"1.2.0"`.

## [1.2.0] - 2026-12-10

### Added
- **Versioned Three-Phase Report (`schema_version: "1.2.0"`)**: Refactored `InspectReport` / `MvfReport` into `structural` (`StructuralReport` with checked `ResourceEstimate` and header-level `MetadataCategories`), `pixel_inspection: Option<PixelInspectionReport>`, `sanitization: Option<SanitizationReport>` (including sorted, deduplicated `removed_categories`), and structured `findings: Vec<Finding>` with `"reject" | "warn" | "info"` severities.
- **Zero-Decode `preflight()`**: Added `mvf_core::preflight` and `mvf_wasm::preflight` executing Stage 0 framing checks, magic-byte sniffing for unsupported formats (`webp`, `gif`, `pdf`, `svg` -> `UNSUPPORTED_FORMAT`), `FORMAT_MISMATCH` warnings against `expected_mime` / `filename`, checked peak-memory caps (`max_estimated_peak_bytes` -> `ESTIMATED_MEMORY_EXCEEDED`), and per-axis dimension limits (`max_width`, `max_height`) without decoding pixels.
- **Header-Only Privacy Detection**: Added zero-decode detection for EXIF, GPS IFD pointer (`0x8825` in IFD0 without sub-IFD walking), embedded thumbnails (TIFF IFD1 or JPEG JFIF thumbnail dimensions), ICC profiles, text/comment chunks, and XMP/IPTC markers (without inflating PNG `iTXt`/`zTXt` payloads), emitting `PRIVACY_METADATA_PRESENT`.
- **Self-Describing Raw Pixel Export (`clean_raw_pixels`)**: Added `mvf_core::clean_raw_pixels` (`CleanMode`, `RawCleanOptions`, `RawCleanOutput`) and `mvf_wasm::clean_raw_pixels` (`SanitizedPixels` with `take_pixels()`, `report()`, and metadata getters). Includes alpha-weighted exact integer area-averaging for RGBA downscaling before 2-px ping-pong edge bleed and skips PNG encoding for direct encoder pipelines.
- **Cross-Target Parity CI**: Added `mvf-cli --dump-golden` (pure-Rust SHA-256 and Base64, zero new crates), `scripts/verify_cross_target.mjs` (Node.js 24 native-vs-WASM bit-exact verifier), and `.github/workflows/ci.yml`.
- **Standalone Browser WASM Benchmark**: Added `docs/bench.html` and `docs/bench-worker.js` measuring `preflight`, `inspect`, `clean_raw_pixels`, and `design_clean` with exact WASM linear memory tracking on deterministic 8 MP and 16 MP stored-block PNGs and user-dropped files.

### Changed
- Unified `MvfError::InvalidCrc` code to `PNG_CRC_FAIL` across `MvfError::code()` and `findings`.
- Updated `docs/` testbench (`index.html`, `app.js`, `worker.js`, `style.css`) to consume the v1.2.0 three-phase report, display `preflight` vs `inspect`/`clean` timings, render severity-styled findings and `removed_categories` chips, and link to `./bench.html`.
- Bumped workspace and crate versions (`mvf-core`, `mvf-wasm`, `mvf-cli`) to `1.2.0`.

## [1.1.1] - 2026-06-01

### Verified Baseline
- Pure-Rust `#![forbid(unsafe_code)]` core (`mvf-core`) and WebAssembly wrapper (`mvf-wasm`) compiling cleanly for `x86_64` and `wasm32-unknown-unknown`.
- Stage 0 pre-decode guards (64 MiB cap, CRC-32 verification, streaming IDAT inflate-bomb defense, 1-byte IDAT flood guard, progressive JPEG scan ceiling, cycle-safe linear primary-chain TIFF/EXIF Orientation parser).
- Straight 8-bit RGBA normalization with deterministic 16-bit integer rounding, `tRNS` hidden RGB preservation, W3C PNG Third Edition color precedence, fail-closed HDR `cICP`/`cicp` gate, and `moxcms 0.9.2` sRGB baking.
- Bit-exact idempotent Mode A (`design_clean`, unconditional `alpha == 0` scrub + symmetric two-pass ping-pong 2-px edge bleed + valid `pHYs` preservation) and Mode B (`ai_safe_export`, solid background flatten + exact integer box/area downscale + Color Type 2 RGB PNG).
- Gate 3B stress audit across 1,167 files: 0 panics/crashes/OOMs, 0 timeouts, 100.00% Pass-2 bit-exact idempotence, 109.22 ms/MP median single-pass `design_clean` throughput on real camera JPEGs, 272.80 MB global peak worker RSS.
