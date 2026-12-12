# Security Policy

## Supported Versions

Security fixes are maintained for the active `1.2.x` release line:

| Version | Supported |
| :--- | :--- |
| `1.2.x` | Supported |
| `< 1.2.0` | Unsupported |

## Reporting a Vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Please report suspected vulnerabilities privately using GitHub's "Report a vulnerability" workflow:

- Private security advisory form: [https://github.com/imagecompressorjs/image-xray/security/advisories/new](https://github.com/imagecompressorjs/image-xray/security/advisories/new)

When submitting a report, please include:

- The affected crate or target (`mvf-core`, `mvf-wasm`, `mvf-cli`, or `docs/`).
- A minimal proof-of-concept input file (PNG or JPEG) or reproduction steps.
- Expected vs. observed behavior (for example: panic, unbounded memory growth, Stage 0 guard bypass, or retained privacy metadata / hidden alpha RGB).

## Response Timeline and Disclosure

- **Acknowledgment:** Maintainers aim to acknowledge receipt within **5 business days**.
- **Triage and Fix:** Confirmed vulnerabilities are tracked privately through the GitHub Security Advisory until a fix and regression test are verified across native and `wasm32-unknown-unknown` targets.
- **Coordinated Disclosure:** Advisory details and proof-of-concept fixtures are published only after a patched version is released and verified, unless an earlier disclosure date is mutually agreed upon with the reporter.

## In-Scope Security Properties

`mvf-core` and `mvf-wasm` are designed with `#![forbid(unsafe_code)]` and fail-closed Stage 0 container guards. Reports affecting the following invariants are treated as security issues:

- Panics, stack overflows, infinite loops, or unchecked arithmetic on untrusted PNG/JPEG inputs.
- Bypass of Stage 0 limits (`max_file_bytes`, `max_pixels`, `max_dim`, `max_width`, `max_height`, `max_aspect_ratio`, `max_estimated_peak_bytes`, CRC-32 validation, streaming zlib decompression bomb cap, IDAT flood guard, EXIF IFD cycle guard, or progressive JPEG scan ceiling).
- Unscrubbed `alpha == 0` hidden RGB leakage, unstripped EXIF/GPS/XMP/IPTC/text/thumbnail/trailing-byte data after sanitization, or silent HDR transfer bypass in cleaners.
