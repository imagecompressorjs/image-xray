# `mvf` — Open-Source Image X-Ray & Two-Mode Deterministic Cleaner (v1)

`mvf` is a pure-Rust, MIT OR Apache-2.0 licensed image inspection and deterministic cleaning engine designed for security-first preprocessing, container forensics, pixel X-Ray diagnostics, and bit-exact reproducible output across Linux x86_64 and `wasm32-unknown-unknown`.

## Architecture

- **`crates/mvf-core`** (`#![forbid(unsafe_code)]`, zero OS calls, `wasm32-unknown-unknown` ready):
  - **Module 1 (`stage0.rs`, `exif.rs`)**: Hand-rolled, zero-allocation checked-arithmetic PNG & JPEG framing scanner with strict CRC-32 verification, bounded streaming `miniz_oxide` IDAT inflate-bomb defense, anti-slowloris 1-byte IDAT flood guard, JPEG length-stepped marker walker (immune to embedded EXIF thumbnail `FF D9`), progressive scan ceiling, cycle-safe stack-allocated TIFF/EXIF Orientation (`0x0112`) parser, and trailing-byte isolation.
  - **Module 2 (`decode.rs`, `transform.rs`)**: Straight non-premultiplied 8-bit RGBA normalization supporting PNG Color Types 0/2/3/4/6 across 1/2/4/8/16-bit depths (with exact deterministic integer 16-bit rounding and `tRNS` hidden RGB preservation), safe `zune-jpeg` CMYK/YCCK handling, objective X-Ray metrics (`alpha == 0` hidden RGB & semi-transparency), and optional Light (`#FFFFFF`), Dark (`#000000`), and Raw RGB diagnostic buffers.
  - **Color Management (`color.rs`)**: W3C PNG Third Edition precedence (`cICP -> iCCP -> sRGB -> gAMA+cHRM -> untagged sRGB`), fail-closed HDR (`PQ=16` / `HLG=18` in `cICP` or embedded ICC `cicp` tag) in cleaners while still inspectable in `inspect()`, factual spec-level color conflict detection without false alarms on benign `sRGB + gAMA 45455`, zero-drift sRGB identity bypass, and `moxcms 0.9.2` RGB-only baking.
  - **Module 3 (`transform.rs`, `encode.rs`)**:
    - `design_clean`: Unconditional `alpha == 0` scrub + symmetric two-pass ping-pong 8-connected outward bleed + valid `pHYs` preservation + bit-exact idempotent canonical PNG encoding.
    - `ai_safe_export`: Unconditional solid-background flattening + exact pure-integer box/area downscale (strict short-circuit no-op when within bounds) + strict `IHDR + IDAT + IEND` Color Type 2 RGB PNG (always strips `pHYs` and ancillary chunks).
- **`crates/mvf-cli`**: 4-core isolated subprocess stress harness (`--worker-mode`) with Linux `setrlimit(RLIMIT_AS)` + `getrusage(RUSAGE_CHILDREN)` / `/proc/<pid>/status` peak RSS tracking, per-file 10s timeout watchdog, panic/OOM/timeout respawn resilience, `--include-synthetic` adversarial corpus generation, and Tables 1–3 Markdown/JSON/JSONL audit reporting.

## Local Development

```bash
# Verify WASM compatibility of mvf-core
rustup target add wasm32-unknown-unknown
cargo check -p mvf-core --target wasm32-unknown-unknown

# Run full deterministic test suite
cargo test --workspace

# Build release CLI and run synthetic stress audit
cargo build --release -p mvf-cli
./target/release/mvf-cli --include-synthetic --workers 4 --timeout-secs 10 --out-dir ./mvf_out
```

## Kaggle Notebook Single-Cell Benchmark & Audit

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

# 2. Verify wasm32-unknown-unknown build cleanliness of mvf-core
rustup target add wasm32-unknown-unknown
cargo check -p mvf-core --target wasm32-unknown-unknown

# 3. Run full automated unit & integration test suite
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
  --timeout-secs 10 \
  --out-dir /tmp/mvf_out

echo ""
echo "Artifacts written to /tmp/mvf_out: report.md, report.json, failures.jsonl"
```

## License

Dual-licensed under either **MIT** (`LICENSE-MIT`) or **Apache-2.0** (`LICENSE-APACHE`), at your option.
