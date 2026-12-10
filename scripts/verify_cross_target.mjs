import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createRequire } from "node:module";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const repoRoot = resolve(__dirname, "..");

const require = createRequire(import.meta.url);
const wasmPkgPath = resolve(repoRoot, "target/wasm-node-pkg/mvf_wasm.js");
const cliPath = resolve(repoRoot, "target/release/mvf-cli");

function sha256Hex(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

function assertEqual(fixtureName, label, actual, expected) {
  if (actual !== expected) {
    throw new Error(
      `[${fixtureName}] mismatch for ${label}: wasm=${JSON.stringify(actual)} native=${JSON.stringify(expected)}`
    );
  }
}

function assertMetaEqual(fixtureName, modeLabel, wasmHandle, expectedMeta) {
  assertEqual(fixtureName, `${modeLabel}.width`, wasmHandle.width, expectedMeta.width);
  assertEqual(fixtureName, `${modeLabel}.height`, wasmHandle.height, expectedMeta.height);
  assertEqual(fixtureName, `${modeLabel}.stride`, wasmHandle.stride, expectedMeta.stride);
  assertEqual(fixtureName, `${modeLabel}.channels`, wasmHandle.channels, expectedMeta.channels);
  assertEqual(
    fixtureName,
    `${modeLabel}.alpha_mode`,
    wasmHandle.alpha_mode,
    expectedMeta.alpha_mode
  );
  assertEqual(
    fixtureName,
    `${modeLabel}.color_space`,
    wasmHandle.color_space,
    expectedMeta.color_space
  );
  assertEqual(
    fixtureName,
    `${modeLabel}.exif_applied`,
    wasmHandle.exif_applied,
    expectedMeta.exif_applied
  );
}

function main() {
  const wasm = require(wasmPkgPath);
  const stdout = execFileSync(cliPath, ["--dump-golden"], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });

  const fixtures = JSON.parse(stdout);
  if (!Array.isArray(fixtures) || fixtures.length === 0) {
    throw new Error("mvf-cli --dump-golden returned an empty fixture list");
  }

  for (const fx of fixtures) {
    const inputBytes = new Uint8Array(Buffer.from(fx.input_b64, "base64"));

    // 1. design_clean PNG bit-exact check
    const dcPng = wasm.design_clean(inputBytes, undefined);
    assertEqual(fx.name, "design_clean_sha256", sha256Hex(dcPng), fx.design_clean_sha256);

    // 2. ai_safe_export PNG bit-exact check
    const aiPng = wasm.ai_safe_export(inputBytes, undefined);
    assertEqual(fx.name, "ai_safe_export_sha256", sha256Hex(aiPng), fx.ai_safe_export_sha256);

    // 3. clean_raw_pixels (design_clean) bit-exact pixels + metadata check
    const rawDcHandle = wasm.clean_raw_pixels(inputBytes, { mode: "design_clean" });
    try {
      assertMetaEqual(fx.name, "raw_dc_meta", rawDcHandle, fx.raw_dc_meta);
      const rawDcPixels = rawDcHandle.take_pixels();
      assertEqual(fx.name, "clean_raw_dc_sha256", sha256Hex(rawDcPixels), fx.clean_raw_dc_sha256);
    } finally {
      rawDcHandle.free();
    }

    // 4. clean_raw_pixels (ai_safe_export) bit-exact pixels + metadata check
    const rawAiHandle = wasm.clean_raw_pixels(inputBytes, { mode: "ai_safe_export" });
    try {
      assertMetaEqual(fx.name, "raw_ai_meta", rawAiHandle, fx.raw_ai_meta);
      const rawAiPixels = rawAiHandle.take_pixels();
      assertEqual(fx.name, "clean_raw_ai_sha256", sha256Hex(rawAiPixels), fx.clean_raw_ai_sha256);
    } finally {
      rawAiHandle.free();
    }

    console.log(`PASS ${fx.name}`);
  }

  console.log(
    `Cross-target bit-exact verification passed across ${fixtures.length} fixtures (4 modes each).`
  );
}

main();
