# Changelog

All notable changes to `mvf` (`mvf-core`, `mvf-wasm`, `mvf-cli`) are documented in this file.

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
