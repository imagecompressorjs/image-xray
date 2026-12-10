# `mvf`: Image Preflight Inspection & Deterministic Sanitization Engine

`mvf` (repository `image-xray`, maintained under `imagecompressorjs`) is a standalone pure-Rust and WebAssembly preflight inspection and sanitization engine designed to sit in front of image compressors, editors, and AI pipelines. It inspects container framing, strips privacy metadata and hidden `alpha == 0` RGB payloads, normalizes EXIF orientation and color spaces to 8-bit sRGB, and exports either canonical PNG bytes or self-describing raw pixels without performing lossy compression itself.

Live browser testbench (GitHub Pages): `https://imagecompressorjs.github.io/image-xray/`

## JavaScript / WebAssembly Usage (`mvf-wasm`)

Use `preflight()` to reject bombs, unsupported formats, or memory overruns before decoding, then call `clean_raw_pixels()` to hand sanitized, upright sRGB pixels directly to a downstream WebP/AVIF/JPEG/PNG encoder without an intermediate PNG re-encode.

```js
import init, { preflight, clean_raw_pixels } from "./pkg/mvf_wasm.js";

await init();

// 1. Zero-decode Stage 0 preflight check (allocates no pixel buffer)
const pre = preflight(fileBytes, {
  filename: file.name,
  expectedMime: file.type,
  maxWidth: 8192,
  maxHeight: 8192,
  maxEstimatedPeakBytes: 256 * 1024 * 1024,
});
console.log(pre.schema_version, pre.structural.resources, pre.findings);

// 2. Sanitize directly to raw sRGB pixels and transfer ownership to a downstream encoder
const handle = clean_raw_pixels(fileBytes, {
  mode: "design_clean", // or "ai_safe_export"
  maxLongEdge: 2048,
});

let pixels;
let meta;
try {
  meta = {
    width: handle.width,
    height: handle.height,
    stride: handle.stride,
    channels: handle.channels, // 3 (RGB) or 4 (RGBA)
    alphaMode: handle.alpha_mode, // "opaque" or "straight"
    colorSpace: handle.color_space, // "sRGB"
    exifApplied: handle.exif_applied,
    report: handle.report(),
  };
  // Moves pixel bytes into a standalone JS Uint8Array detached from WASM linear memory
  pixels = handle.take_pixels();
} finally {
  handle.free();
}

// Pass `pixels` and `meta` into your downstream encoder (WebP, AVIF, JPEG, PNG, canvas, etc.)
```

## Architecture

- **`crates/mvf-core`** (`#![forbid(unsafe_code)]`, zero OS calls, `wasm32-unknown-unknown` ready):
  - **Stage 0 Preflight (`stage0.rs`, `exif.rs`)**: Zero-decode PNG and JPEG container scanner with checked arithmetic, strict CRC-32 verification, bounded streaming `miniz_oxide` IDAT inflate-bomb defense, anti-slowloris 1-byte IDAT flood guard, magic-byte sniffing (`webp`, `gif`, `pdf`, `svg`), `FORMAT_MISMATCH` checks, checked `ResourceEstimate` peak-memory gating, cycle-safe primary-chain TIFF/EXIF parser with IFD0 GPS tag (`0x8825`) and thumbnail presence detection, header-only XMP/IPTC detection without zlib inflation, and trailing-byte isolation.
  - **Stage 1 Pixel Inspection (`decode.rs`, `transform.rs`)**: Straight non-premultiplied 8-bit RGBA decode across PNG Color Types 0/2/3/4/6 and 1/2/4/8/16-bit depths (with exact deterministic integer 16-bit rounding and `tRNS` hidden RGB preservation), safe `zune-jpeg` CMYK/YCCK handling, and alpha diagnostics (`zero_alpha_pixel_count`, `zero_alpha_non_uniform_rgb_pct`, `semi_transparent_pixel_count`).
  - **Color Management (`color.rs`)**: W3C PNG Third Edition precedence (`cICP -> iCCP -> sRGB -> gAMA+cHRM -> untagged sRGB`), fail-closed HDR (`PQ=16` / `HLG=18` in `cICP` or ICC `cicp` tag) in cleaners while still inspectable in `preflight()`/`inspect()`, factual color conflict detection without false alarms on benign `sRGB + gAMA 45455`, zero-drift sRGB identity bypass, and `moxcms 0.9.2` RGB-only baking.
  - **Stage 2 Sanitization (`transform.rs`, `encode.rs`, `lib.rs`)**:
    - `clean_raw_pixels`: Self-describing raw 8-bit sRGB pixel export (`DesignClean` or `AiSafeExport`) with alpha-weighted exact integer area-averaging for RGBA downscaling before 2-px ping-pong edge bleed, skipping PNG encoding entirely.
    - `design_clean`: Unconditional `alpha == 0` scrub + symmetric two-pass ping-pong 8-connected outward bleed + valid `pHYs` preservation + canonical PNG encoding.
    - `ai_safe_export`: Unconditional solid-background flattening + exact integer box/area downscale (strict short-circuit no-op when within bounds) + canonical Color Type 2 RGB PNG (strips `pHYs` and all ancillary chunks).
- **`crates/mvf-wasm`** (`#![forbid(unsafe_code)]`, single-threaded `cdylib`): Thin `wasm-bindgen` wrapper exposing `preflight`, `inspect`, `design_clean`, `ai_safe_export`, `clean_raw_pixels` (`SanitizedPixels`), `reveal_raw_rgba`, `sample_hidden_alpha_png`, and `sample_rotated_exif_jpeg` with JSON-compatible plain object serialization and structured `{ code, message }` errors.
- **`crates/mvf-cli`**: 4-core isolated subprocess stress harness (`--worker-mode`), Linux `setrlimit(RLIMIT_AS)`, peak RSS tracking, 30s per-file watchdog, `--include-synthetic` adversarial corpus generation, `--dump-golden` cross-target parity generator, and Tables 1-3 Markdown/JSON/JSONL reporting.
- **`docs/`**: Static HTML/CSS/ES module browser testbench (`index.html`) and standalone single-worker WASM benchmark suite (`bench.html`).

## Stable Error & Finding Codes (`schema_version: "1.2.0"`)

All `MvfError::code()` values and `InspectReport.findings[].code` entries share these stable identifiers and severity levels:

| Code | Severity | Meaning |
| :--- | :--- | :--- |
| `PNG_CRC_FAIL` | `reject` | PNG chunk failed strict IEEE CRC-32 verification. |
| `DECOMPRESSION_BOMB` | `reject` | Zlib stream expanded past exact expected scanline or ICC cap. |
| `IDAT_FLOOD` | `reject` | PNG exceeded unbounded IDAT chunk count with sub-threshold average payload size. |
| `EXIF_CYCLE` | `reject` | Primary TIFF/EXIF IFD chain contains a cyclic or out-of-bounds offset loop. |
| `PIXELS_EXCEEDED` | `reject` | Image pixel count `width * height` exceeds `max_pixels`. |
| `DIM_EXCEEDED` | `reject` | Width or height exceeds `max_dim`, `max_width`, or `max_height`. |
| `ASPECT_RATIO_EXCEEDED` | `reject` | Image aspect ratio exceeds configured maximum ratio. |
| `FILE_TOO_LARGE` | `reject` | Input byte length exceeds `max_file_bytes` (default 64 MiB). |
| `ESTIMATED_MEMORY_EXCEEDED` | `reject` | Stage 0 checked `estimated_peak_bytes` exceeds `max_estimated_peak_bytes`. |
| `PROGRESSIVE_SCAN_LIMIT` | `reject` | JPEG SOS scan count or `pixels * scans` exceeds progressive ceiling. |
| `UNSUPPORTED_HDR_TRANSFER` | `reject` | HDR transfer function (`PQ=16` or `HLG=18`) in `cICP` or ICC `cicp` tag; fail-closed in cleaners. |
| `UNSUPPORTED_COLORSPACE` | `reject` | Non-RGB/Gray/CMYK or unconvertible color space detected. |
| `UNSUPPORTED_FORMAT` | `reject` | Sniffed magic bytes match an unsupported format (`webp`, `gif`, `pdf`, `svg`). |
| `FORMAT_MISMATCH` | `warn` | Supplied `expected_mime` or `filename` extension disagrees with sniffed PNG/JPEG magic bytes. |
| `TRAILING_BYTES` | `warn` | Non-zero payload bytes appended after PNG `IEND` or JPEG `EOI`. |
| `HIDDEN_ALPHA_RGB` | `warn` | Fully transparent (`alpha == 0`) pixels carry non-zero RGB values. |
| `CONFLICTING_COLOR_CHUNKS` | `warn` | Specification-level conflicting PNG color chunks (e.g. `iCCP` + `sRGB`, non-canonical `gAMA`). |
| `APNG_DETECTED` | `warn` | PNG contains APNG animation control chunk (`acTL`). |
| `JPEG_MPF_DETECTED` | `warn` | JPEG contains APP2 Multi-Picture Format (`MPF\0`) marker. |
| `EXIF_ORIENTATION` | `info` | EXIF Orientation (`0x0112`) is in `2..=8` and will be baked upright on sanitization. |
| `NON_SRGB_ICC` | `info` | Embedded non-sRGB ICC profile detected; converted to 8-bit sRGB on sanitization. |
| `PRIVACY_METADATA_PRESENT` | `info` | Header-level EXIF, GPS tag (`0x8825`), text/comment, XMP/IPTC, or embedded thumbnail detected. |

## Verified Gate 3B Benchmark (`mvf-core` v1.1.1)

| Metric | Observed Result |
| :--- | :--- |
| Total Files Audited | 1,167 |
| Panics / Crashes / OOMs | 0 |
| Timeouts | 0 |
| Pass-2 Bit-Exact Idempotence (`design_clean` & `ai_safe_export`) | 100.00% |
| Single-Pass `design_clean` Median Throughput (Real Camera JPEGs) | 109.22 ms/MP |
| Global Peak Worker RSS | 272.80 MB |

### Reproducing the Gate 3B Benchmark Locally

```bash
# 1. Build optimized release CLI binary
cargo build --release -p mvf-cli

# 2. Download the official PngSuite corpus (optional alongside your own camera JPEG corpus)
mkdir -p /tmp/pngsuite
curl -fsSL http://www.schaik.com/pngsuite/PngSuite-2017jul19.tgz -o /tmp/PngSuite.tgz
tar -xzf /tmp/PngSuite.tgz -C /tmp/pngsuite

# 3. Run the 4-core isolated worker harness and emit report.md, report.json, and failures.jsonl
./target/release/mvf-cli \
  --corpus PngSuite=/tmp/pngsuite \
  --include-synthetic \
  --workers 4 \
  --timeout-secs 30 \
  --out-dir ./mvf_out
```

## Single-Worker Browser WASM Benchmark (`docs/bench.html`)

Run `docs/bench.html` locally or on GitHub Pages to measure `preflight`, `inspect`, `clean_raw_pixels` (with `take_pixels()` + `.free()`), and `design_clean` inside a single Web Worker with exact WASM linear memory tracking (`memory.buffer.byteLength`).

> Status: Pending real-device measurements after v1.2.0 deployment. Populate the cells below using the output table from `docs/bench.html`.

| Device / Browser | Input Fixture | `preflight` (ms) | `inspect` (ms) | `clean_raw_pixels` (ms) | `design_clean` (ms) | Peak WASM Linear Memory (MB) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| Desktop (TBD) | 8 MP (`3840x2160` RGBA PNG) | TBD | TBD | TBD | TBD | TBD |
| Desktop (TBD) | 16 MP (`4000x4000` RGBA PNG) | TBD | TBD | TBD | TBD | TBD |
| Mobile (TBD) | 8 MP (`3840x2160` RGBA PNG) | TBD | TBD | TBD | TBD | TBD |
| Mobile (TBD) | 16 MP (`4000x4000` RGBA PNG) | TBD | TBD | TBD | TBD | TBD |

## Build & Cross-Target Verification Commands

```bash
# 1. Verify WASM compilation for both mvf-core and mvf-wasm
rustup target add wasm32-unknown-unknown
cargo check --target wasm32-unknown-unknown -p mvf-core -p mvf-wasm

# 2. Run the full workspace test suite
cargo test --workspace

# 3. Build the browser WebAssembly package into docs/pkg (requires wasm-pack 0.15.1)
wasm-pack build crates/mvf-wasm --target web --profile wasm-release --no-gitignore --out-dir ../../docs/pkg

# 4. Verify bit-exact parity between native x86_64 and wasm32 (Node.js 24)
wasm-pack build crates/mvf-wasm --target nodejs --profile wasm-release --no-gitignore --out-dir ../../target/wasm-node-pkg
cargo build --release -p mvf-cli
node scripts/verify_cross_target.mjs
```

## Kaggle Notebook Single-Cell Verification

Copy and paste the following cell into a Kaggle Notebook (with Internet enabled) inside your cloned repository root:

```bash
%%bash
set -euo pipefail

# 1. Verify or install Rust >= 1.89
export PATH="$HOME/.cargo/bin:$PATH"
if ! command -v rustc >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
  export PATH="$HOME/.cargo/bin:$PATH"
fi
rustup update stable
rustup default stable
rustc --version
cargo --version

# 2. Verify wasm32-unknown-unknown build cleanliness of mvf-core and mvf-wasm
rustup target add wasm32-unknown-unknown
cargo check --target wasm32-unknown-unknown -p mvf-core -p mvf-wasm

# 3. Run full automated unit and integration test suite
cargo test --workspace

# 4. Build optimized release binary (with panic = "unwind" for worker catch_unwind)
cargo build --release -p mvf-cli

# 5. Download and extract official PngSuite corpus
rm -rf /tmp/pngsuite /tmp/mvf_out
mkdir -p /tmp/pngsuite
curl -fsSL http://www.schaik.com/pngsuite/PngSuite-2017jul19.tgz -o /tmp/PngSuite.tgz
tar -xzf /tmp/PngSuite.tgz -C /tmp/pngsuite

# 6. Run 4-core isolated stress harness on PngSuite + SyntheticAdversarial and print Tables 1-3
./target/release/mvf-cli \
  --corpus PngSuite=/tmp/pngsuite \
  --include-synthetic \
  --workers 4 \
  --timeout-secs 30 \
  --out-dir /tmp/mvf_out

echo ""
echo "Artifacts written to /tmp/mvf_out: report.md, report.json, failures.jsonl"
```

## License

Dual-licensed under either **MIT** (`LICENSE-MIT`) or **Apache-2.0** (`LICENSE-APACHE`), at your option.
