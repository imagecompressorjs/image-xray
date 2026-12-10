let wasmBundlePromise = null;

async function ensureWasm() {
  if (!wasmBundlePromise) {
    wasmBundlePromise = (async () => {
      try {
        const mod = await import("./pkg/mvf_wasm.js");
        const initOutput = await mod.default();
        return { mod, initOutput };
      } catch (err) {
        wasmBundlePromise = null;
        const detail = err instanceof Error ? err.message : String(err);
        throw {
          code: "WASM_LOAD_ERROR",
          message:
            "Failed to load ./pkg/mvf_wasm.js. Build docs/pkg with wasm-pack before running locally. Detail: " +
            detail,
        };
      }
    })();
  }
  return wasmBundlePromise;
}

function normalizeError(err, fallbackCode = "BENCH_ERROR") {
  if (
    err &&
    typeof err === "object" &&
    typeof err.code === "string" &&
    typeof err.message === "string"
  ) {
    return { code: err.code, message: err.message };
  }
  if (err instanceof Error) {
    return { code: fallbackCode, message: err.message };
  }
  return { code: fallbackCode, message: String(err) };
}

function readWasmMemoryMb(initOutput) {
  if (!initOutput || !initOutput.memory || !initOutput.memory.buffer) {
    return 0;
  }
  return initOutput.memory.buffer.byteLength / (1024 * 1024);
}

// IEEE 802.3 CRC-32 lookup table (polynomial 0xEDB88320).
const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32Update(crc, buf, offset, len) {
  let c = crc >>> 0;
  const end = offset + len;
  for (let i = offset; i < end; i++) {
    c = CRC32_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return c >>> 0;
}

function writeU32BE(buf, offset, val) {
  buf[offset] = (val >>> 24) & 0xff;
  buf[offset + 1] = (val >>> 16) & 0xff;
  buf[offset + 2] = (val >>> 8) & 0xff;
  buf[offset + 3] = val & 0xff;
}

/**
 * Deterministic pure-JS stored-block uncompressed zlib RGBA PNG builder.
 * Produces identical bytes across Chrome, Firefox, and Safari without Canvas premultiplication.
 * Includes opaque foreground, semi-transparent rim, and alpha == 0 pixels carrying non-zero RGB
 * so inspect(), clean_raw_pixels(), and design_clean() exercise full scrub and 2-px edge bleed.
 */
function buildSyntheticRgbaPng(width, height) {
  const PNG_SIG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const TYPE_IHDR = new Uint8Array([0x49, 0x48, 0x44, 0x52]);
  const TYPE_IDAT = new Uint8Array([0x49, 0x44, 0x41, 0x54]);
  const TYPE_IEND = new Uint8Array([0x49, 0x45, 0x4e, 0x44]);
  const ZLIB_HDR = new Uint8Array([0x78, 0x01]);

  const MAX_STORED_BLOCK = 65535;
  const IDAT_CHUNK_BYTES = 1024 * 1024;
  const rowBytes = 1 + width * 4;
  const rawLen = height * rowBytes;
  const numBlocks = Math.ceil(rawLen / MAX_STORED_BLOCK);
  const zlibLen = 2 + rawLen + numBlocks * 5 + 4;
  const numIdats = Math.ceil(zlibLen / IDAT_CHUNK_BYTES);
  const totalLen = 8 + (12 + 13) + numIdats * 12 + zlibLen + 12;

  const png = new Uint8Array(totalLen);
  let outPos = 0;

  // 1. PNG signature
  png.set(PNG_SIG, outPos);
  outPos += 8;

  // 2. IHDR chunk (13 bytes, 8-bit Color Type 6 RGBA)
  writeU32BE(png, outPos, 13);
  outPos += 4;
  const ihdrStart = outPos;
  png.set(TYPE_IHDR, outPos);
  outPos += 4;
  writeU32BE(png, outPos, width);
  writeU32BE(png, outPos + 4, height);
  png[outPos + 8] = 8; // bit depth
  png[outPos + 9] = 6; // color type RGBA
  png[outPos + 10] = 0; // compression
  png[outPos + 11] = 0; // filter
  png[outPos + 12] = 0; // interlace
  outPos += 13;
  const ihdrCrc = (crc32Update(0xffffffff, png, ihdrStart, 17) ^ 0xffffffff) >>> 0;
  writeU32BE(png, outPos, ihdrCrc);
  outPos += 4;

  // 3. Streaming IDAT writer directly into pre-allocated png buffer
  let zlibRemaining = zlibLen;
  let chunkRemaining = 0;
  let chunkCrc = 0xffffffff;

  function openIdatChunk() {
    const payloadLen = Math.min(IDAT_CHUNK_BYTES, zlibRemaining);
    writeU32BE(png, outPos, payloadLen);
    outPos += 4;
    png.set(TYPE_IDAT, outPos);
    outPos += 4;
    chunkRemaining = payloadLen;
    chunkCrc = crc32Update(0xffffffff, TYPE_IDAT, 0, 4);
  }

  function writeZlibBytes(src, offset, len) {
    let off = offset;
    let rem = len;
    while (rem > 0) {
      if (chunkRemaining === 0) {
        openIdatChunk();
      }
      const take = Math.min(rem, chunkRemaining);
      png.set(src.subarray(off, off + take), outPos);
      chunkCrc = crc32Update(chunkCrc, src, off, take);
      outPos += take;
      off += take;
      rem -= take;
      chunkRemaining -= take;
      zlibRemaining -= take;
      if (chunkRemaining === 0) {
        writeU32BE(png, outPos, (chunkCrc ^ 0xffffffff) >>> 0);
        outPos += 4;
      }
    }
  }

  writeZlibBytes(ZLIB_HDR, 0, 2);

  let adlerS1 = 1;
  let adlerS2 = 0;
  let rawRemaining = rawLen;
  let blockRemaining = 0;
  const blkHdr = new Uint8Array(5);
  const rowBuf = new Uint8Array(rowBytes);

  const x0 = Math.floor(width * 0.2);
  const x1 = Math.floor(width * 0.8);
  const y0 = Math.floor(height * 0.2);
  const y1 = Math.floor(height * 0.8);

  for (let y = 0; y < height; y++) {
    rowBuf[0] = 0; // Filter type 0 (None)
    const inY = y >= y0 && y < y1;
    const onYEdge = y === y0 || y === y1 - 1;
    for (let x = 0; x < width; x++) {
      const p = 1 + x * 4;
      if (inY && x >= x0 && x < x1) {
        const onEdge = onYEdge || x === x0 || x === x1 - 1;
        rowBuf[p] = (x * 3 + y) & 0xff;
        rowBuf[p + 1] = (y * 5 + 40) & 0xff;
        rowBuf[p + 2] = ((x ^ y) + 120) & 0xff;
        rowBuf[p + 3] = onEdge ? 128 : 255;
      } else {
        // Hidden RGB payload inside alpha == 0 region
        rowBuf[p] = 220;
        rowBuf[p + 1] = (x + y) & 0xff;
        rowBuf[p + 2] = 95;
        rowBuf[p + 3] = 0;
      }
    }

    // Update Adler-32 in bounded slices
    let ap = 0;
    while (ap < rowBytes) {
      const aEnd = Math.min(ap + 2048, rowBytes);
      for (let i = ap; i < aEnd; i++) {
        adlerS1 += rowBuf[i];
        adlerS2 += adlerS1;
      }
      adlerS1 %= 65521;
      adlerS2 %= 65521;
      ap = aEnd;
    }

    // Emit row into stored DEFLATE blocks
    let rOff = 0;
    while (rOff < rowBytes) {
      if (blockRemaining === 0) {
        const blkLen = Math.min(MAX_STORED_BLOCK, rawRemaining);
        const bfinal = blkLen === rawRemaining ? 1 : 0;
        const nlen = ~blkLen & 0xffff;
        blkHdr[0] = bfinal;
        blkHdr[1] = blkLen & 0xff;
        blkHdr[2] = (blkLen >>> 8) & 0xff;
        blkHdr[3] = nlen & 0xff;
        blkHdr[4] = (nlen >>> 8) & 0xff;
        writeZlibBytes(blkHdr, 0, 5);
        blockRemaining = blkLen;
      }
      const take = Math.min(rowBytes - rOff, blockRemaining);
      writeZlibBytes(rowBuf, rOff, take);
      rOff += take;
      blockRemaining -= take;
      rawRemaining -= take;
    }
  }

  const adlerBuf = new Uint8Array(4);
  const adlerVal = ((adlerS2 << 16) | adlerS1) >>> 0;
  writeU32BE(adlerBuf, 0, adlerVal);
  writeZlibBytes(adlerBuf, 0, 4);

  // 4. IEND chunk
  writeU32BE(png, outPos, 0);
  outPos += 4;
  png.set(TYPE_IEND, outPos);
  outPos += 4;
  const iendCrc = (crc32Update(0xffffffff, TYPE_IEND, 0, 4) ^ 0xffffffff) >>> 0;
  writeU32BE(png, outPos, iendCrc);
  outPos += 4;

  if (outPos !== totalLen || zlibRemaining !== 0 || chunkRemaining !== 0) {
    throw new Error("Synthetic PNG byte length invariant failed");
  }
  return png;
}

function runBenchSuite(mod, initOutput, bytes, label, filename, mime) {
  const preflightOpts = {};
  if (filename) {
    preflightOpts.filename = filename;
  }
  if (mime) {
    preflightOpts.expectedMime = mime;
  }

  let peakMb = readWasmMemoryMb(initOutput);
  const trackMem = () => {
    const cur = readWasmMemoryMb(initOutput);
    if (cur > peakMb) {
      peakMb = cur;
    }
    return cur;
  };

  const stages = [];

  // 1. preflight
  const t0 = performance.now();
  const pfReport = mod.preflight(bytes, preflightOpts);
  const preflightMs = performance.now() - t0;
  const memAfterPreflight = trackMem();
  stages.push({
    stage: "preflight",
    ms: preflightMs,
    memMb: memAfterPreflight,
    peakMb,
    detail: `${pfReport.structural.width}x${pfReport.structural.height} (${pfReport.structural.format})`,
  });

  // 2. inspect
  const t1 = performance.now();
  const inspReport = mod.inspect(bytes, preflightOpts);
  const inspectMs = performance.now() - t1;
  const memAfterInspect = trackMem();
  stages.push({
    stage: "inspect",
    ms: inspectMs,
    memMb: memAfterInspect,
    peakMb,
    detail: `alpha=0 non-zero: ${inspReport.pixel_inspection.zero_alpha_non_uniform_rgb_pct.toFixed(1)}%`,
  });

  // 3. clean_raw_pixels (always call take_pixels() and .free() in finally)
  const t2 = performance.now();
  let rawPixelsLen = 0;
  let rawMeta = "";
  let rawHandle = null;
  try {
    rawHandle = mod.clean_raw_pixels(bytes, { mode: "design_clean" });
    rawMeta = `${rawHandle.width}x${rawHandle.height} ch=${rawHandle.channels} ${rawHandle.alpha_mode}`;
    const owned = rawHandle.take_pixels();
    rawPixelsLen = owned.byteLength;
  } finally {
    if (rawHandle) {
      rawHandle.free();
    }
  }
  const cleanRawMs = performance.now() - t2;
  const memAfterRaw = trackMem();
  stages.push({
    stage: "clean_raw_pixels",
    ms: cleanRawMs,
    memMb: memAfterRaw,
    peakMb,
    detail: `${rawMeta} (${(rawPixelsLen / (1024 * 1024)).toFixed(2)} MB raw)`,
  });

  // 4. design_clean
  const t3 = performance.now();
  const cleanedPng = mod.design_clean(bytes);
  const designCleanMs = performance.now() - t3;
  const memAfterDesign = trackMem();
  stages.push({
    stage: "design_clean",
    ms: designCleanMs,
    memMb: memAfterDesign,
    peakMb,
    detail: `${(cleanedPng.byteLength / (1024 * 1024)).toFixed(2)} MB PNG`,
  });

  const mp =
    (pfReport.structural.width * pfReport.structural.height) / 1_000_000;

  return {
    label,
    width: pfReport.structural.width,
    height: pfReport.structural.height,
    megapixels: mp,
    inputBytes: bytes.byteLength,
    peakWasmMemoryMb: peakMb,
    stages,
  };
}

self.addEventListener("message", async (event) => {
  const msg = event.data;
  if (!msg || typeof msg !== "object") {
    return;
  }
  const { id, type } = msg;

  try {
    const { mod, initOutput } = await ensureWasm();

    if (type === "bench_synthetic") {
      const width = msg.width;
      const height = msg.height;
      const label = msg.label || `${width}x${height} synthetic RGBA PNG`;
      self.postMessage({
        type: "bench_status",
        id,
        status: `Generating deterministic ${width} x ${height} RGBA PNG...`,
      });
      const tGen = performance.now();
      const bytes = buildSyntheticRgbaPng(width, height);
      const genMs = performance.now() - tGen;
      self.postMessage({
        type: "bench_status",
        id,
        status: `Generated ${(bytes.byteLength / (1024 * 1024)).toFixed(2)} MB PNG in ${genMs.toFixed(0)} ms. Running WASM benchmark...`,
      });
      const result = runBenchSuite(
        mod,
        initOutput,
        bytes,
        label,
        `synthetic_${width}x${height}.png`,
        "image/png"
      );
      self.postMessage({ type: "bench_result", id, ok: true, result, genMs });
      return;
    }

    if (type === "bench_file") {
      const inputBytes =
        msg.bytes instanceof Uint8Array ? msg.bytes : new Uint8Array(msg.bytes);
      const label = msg.filename || "User file";
      self.postMessage({
        type: "bench_status",
        id,
        status: `Running WASM benchmark on ${label}...`,
      });
      const result = runBenchSuite(
        mod,
        initOutput,
        inputBytes,
        label,
        msg.filename || "",
        msg.mime || ""
      );
      self.postMessage({ type: "bench_result", id, ok: true, result, genMs: null });
    }
  } catch (err) {
    self.postMessage({
      type: "bench_result",
      id,
      ok: false,
      error: normalizeError(err),
    });
  }
});
