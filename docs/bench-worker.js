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

// Deterministic 32-bit PRNG (Mulberry32) for repeatable photographic texture synthesis.
function mulberry32(seed) {
  let a = seed >>> 0;
  return function nextRand() {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Deterministic pure-JS baseline sequential DCT (SOF0) YCbCr 4:4:4 JPEG fallback
 * used only when OffscreenCanvas is unavailable. Produces valid ITU-T T.81 framing
 * with deterministic photographic gradients and non-zero AC coefficients per MCU.
 */
function buildMinimalBaselineJpeg(width, height) {
  const mcuCols = Math.ceil(width / 8);
  const mcuRows = Math.ceil(height / 8);
  const mcuCount = mcuCols * mcuRows;

  // Standard ITU-T T.81 Table K.3 luminance DC Huffman codes for categories 0..=11
  const DC_CODES = [
    0x00, 0x02, 0x03, 0x04, 0x05, 0x06, 0x0e, 0x1e, 0x3e, 0x7e, 0xfe, 0x1fe,
  ];
  const DC_LENS = [2, 3, 3, 3, 3, 3, 4, 5, 6, 7, 8, 9];

  // Standard quantization matrix (all >= 1)
  const QTABLE = [
    16, 11, 10, 16, 24, 40, 51, 61,
    12, 12, 14, 19, 26, 58, 60, 55,
    14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77,
    24, 35, 55, 64, 81, 104, 113, 92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103, 99,
  ];

  let cap = Math.max(4096, mcuCount * 10 + 512);
  let out = new Uint8Array(cap);
  let pos = 0;

  function ensureCap(extra) {
    if (pos + extra <= cap) {
      return;
    }
    while (pos + extra > cap) {
      cap *= 2;
    }
    const next = new Uint8Array(cap);
    next.set(out.subarray(0, pos), 0);
    out = next;
  }

  function pushByte(b) {
    ensureCap(1);
    out[pos++] = b & 0xff;
  }

  function pushBytes(arr) {
    ensureCap(arr.length);
    for (let i = 0; i < arr.length; i++) {
      out[pos++] = arr[i] & 0xff;
    }
  }

  // SOI
  pushBytes([0xff, 0xd8]);

  // APP0 JFIF 1.01
  pushBytes([
    0xff, 0xe0, 0x00, 0x10,
    0x4a, 0x46, 0x49, 0x46, 0x00,
    0x01, 0x01, 0x00,
    0x00, 0x01, 0x00, 0x01,
    0x00, 0x00,
  ]);

  // DQT (table 0, 8-bit)
  pushBytes([0xff, 0xdb, 0x00, 0x43, 0x00]);
  pushBytes(QTABLE);

  // SOF0 (8-bit, 3 components YCbCr 4:4:4)
  pushBytes([
    0xff, 0xc0, 0x00, 0x11, 0x08,
    (height >>> 8) & 0xff, height & 0xff,
    (width >>> 8) & 0xff, width & 0xff,
    0x03,
    0x01, 0x11, 0x00,
    0x02, 0x11, 0x00,
    0x03, 0x11, 0x00,
  ]);

  // DHT DC table 0 (Table K.3)
  pushBytes([
    0xff, 0xc4, 0x00, 0x1f, 0x00,
    0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0,
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
  ]);

  // DHT AC table 0 (2 symbols at length 2: 0x00 EOB -> 00, 0x01 run=0/size=1 -> 01)
  pushBytes([
    0xff, 0xc4, 0x00, 0x15, 0x10,
    0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0x00, 0x01,
  ]);

  // SOS (3 components, all using DC0 / AC0)
  pushBytes([
    0xff, 0xda, 0x00, 0x0c, 0x03,
    0x01, 0x00,
    0x02, 0x00,
    0x03, 0x00,
    0x00, 0x3f, 0x00,
  ]);

  // Bit writer with JPEG 0xFF -> 0xFF 0x00 byte stuffing
  let bitBuf = 0;
  let bitCount = 0;

  function writeBits(val, len) {
    bitBuf = (bitBuf << len) | (val & ((1 << len) - 1));
    bitCount += len;
    while (bitCount >= 8) {
      bitCount -= 8;
      const b = (bitBuf >>> bitCount) & 0xff;
      ensureCap(2);
      out[pos++] = b;
      if (b === 0xff) {
        out[pos++] = 0x00;
      }
    }
  }

  function writeDcAndAc(diff, acSignBit) {
    if (diff === 0) {
      writeBits(DC_CODES[0], DC_LENS[0]);
    } else {
      const abs = diff < 0 ? -diff : diff;
      const cat = 32 - Math.clz32(abs);
      writeBits(DC_CODES[cat], DC_LENS[cat]);
      const magBits = diff > 0 ? diff : diff + ((1 << cat) - 1);
      writeBits(magBits, cat);
    }
    // Emit AC1 (symbol 0x01 -> code 0b01, len 2) + 1-bit sign, then EOB (0x00 -> 0b00, len 2)
    writeBits(0x01, 2);
    writeBits(acSignBit & 1, 1);
    writeBits(0x00, 2);
  }

  let prevY = 0;
  let prevCb = 0;
  let prevCr = 0;

  for (let by = 0; by < mcuRows; by++) {
    const ny = Math.floor((by * 100) / Math.max(1, mcuRows - 1));
    for (let bx = 0; bx < mcuCols; bx++) {
      const nx = Math.floor((bx * 100) / Math.max(1, mcuCols - 1));
      const hash = ((bx * 37 + by * 17) ^ (bx * by)) & 7;
      // Quantized DC values bounded cleanly in [-50, 50]
      const dcY = Math.floor(((ny - 50) * 3) / 4) + hash - 4;
      const dcCb = Math.floor(((50 - nx) * 2) / 5) - Math.floor(ny / 6);
      const dcCr = Math.floor(((nx - 50) * 2) / 5) + Math.floor((ny - 50) / 5);

      const signBit = (bx ^ by) & 1;
      writeDcAndAc(dcY - prevY, signBit);
      prevY = dcY;
      writeDcAndAc(dcCb - prevCb, signBit ^ 1);
      prevCb = dcCb;
      writeDcAndAc(dcCr - prevCr, (bx + by) & 1);
      prevCr = dcCr;
    }
  }

  // Pad trailing partial byte with 1-bits per JPEG spec
  if (bitCount > 0) {
    const pad = 8 - bitCount;
    writeBits((1 << pad) - 1, pad);
  }

  // EOI
  pushBytes([0xff, 0xd9]);

  return out.subarray(0, pos);
}

/**
 * Generates a deterministic seeded 8 MP photographic opaque JPEG scene.
 * Uses OffscreenCanvas + convertToBlob({ type: "image/jpeg", quality: 0.85 }) when available,
 * falling back to buildMinimalBaselineJpeg() otherwise.
 */
async function buildSyntheticPhotoJpeg(width, height) {
  if (typeof OffscreenCanvas !== "undefined") {
    try {
      const canvas = new OffscreenCanvas(width, height);
      const ctx = canvas.getContext("2d", { alpha: false });
      if (ctx && typeof canvas.convertToBlob === "function") {
        const rand = mulberry32(0x51a7f3c9);

        // 1. Multi-stop daylight sky gradient
        const sky = ctx.createLinearGradient(0, 0, 0, height * 0.65);
        sky.addColorStop(0, "#1d3557");
        sky.addColorStop(0.45, "#457b9d");
        sky.addColorStop(0.82, "#a8c5d9");
        sky.addColorStop(1, "#e8c89e");
        ctx.fillStyle = sky;
        ctx.fillRect(0, 0, width, height);

        // 2. Warm sun halo
        const sun = ctx.createRadialGradient(
          width * 0.72,
          height * 0.34,
          width * 0.01,
          width * 0.72,
          height * 0.34,
          width * 0.28
        );
        sun.addColorStop(0, "rgba(255, 245, 224, 0.92)");
        sun.addColorStop(0.35, "rgba(244, 185, 118, 0.45)");
        sun.addColorStop(1, "rgba(244, 185, 118, 0)");
        ctx.fillStyle = sun;
        ctx.fillRect(0, 0, width, height * 0.75);

        // 3. Three deterministic layered ridge silhouettes
        const ridges = [
          { baseY: height * 0.56, amp: height * 0.12, step: 64, color: "#4c6273" },
          { baseY: height * 0.66, amp: height * 0.11, step: 48, color: "#344955" },
          { baseY: height * 0.77, amp: height * 0.08, step: 36, color: "#23323b" },
        ];
        for (let r = 0; r < ridges.length; r++) {
          const cfg = ridges[r];
          ctx.beginPath();
          ctx.moveTo(0, height);
          let yCur = cfg.baseY;
          for (let x = 0; x <= width + cfg.step; x += cfg.step) {
            const wave =
              Math.sin(x * (0.0022 + r * 0.0014) + r * 2.1) * cfg.amp * 0.65 +
              Math.cos(x * (0.0071 + r * 0.0023)) * cfg.amp * 0.28;
            yCur = cfg.baseY + wave + (rand() - 0.5) * cfg.amp * 0.22;
            ctx.lineTo(x, yCur);
          }
          ctx.lineTo(width, height);
          ctx.closePath();
          ctx.fillStyle = cfg.color;
          ctx.fill();
        }

        // 4. Foreground lake reflection gradient and crisp architectural edge geometry
        const water = ctx.createLinearGradient(0, height * 0.78, 0, height);
        water.addColorStop(0, "#2c4654");
        water.addColorStop(0.5, "#1f3440");
        water.addColorStop(1, "#121f27");
        ctx.fillStyle = water;
        ctx.fillRect(0, height * 0.8, width, height * 0.2);

        for (let i = 0; i < 42; i++) {
          const rx = Math.floor(rand() * width);
          const ry = Math.floor(height * 0.81 + rand() * height * 0.17);
          const rw = Math.floor(90 + rand() * 340);
          const rh = Math.floor(2 + rand() * 6);
          ctx.fillStyle =
            i % 2 === 0 ? "rgba(244, 211, 158, 0.24)" : "rgba(176, 212, 232, 0.18)";
          ctx.fillRect(rx, ry, rw, rh);
        }

        // 5. Deterministic tiled photographic micro-texture for realistic JPEG entropy
        const tileSize = 256;
        const tile = new OffscreenCanvas(tileSize, tileSize);
        const tctx = tile.getContext("2d");
        if (tctx) {
          const imgData = tctx.createImageData(tileSize, tileSize);
          const data = imgData.data;
          for (let p = 0; p < data.length; p += 4) {
            const lum = Math.floor(rand() * 256);
            const chroma = Math.floor((rand() - 0.5) * 32);
            data[p] = Math.max(0, Math.min(255, lum + chroma));
            data[p + 1] = lum;
            data[p + 2] = Math.max(0, Math.min(255, lum - chroma));
            data[p + 3] = 255;
          }
          tctx.putImageData(imgData, 0, 0);
          const pattern = ctx.createPattern(tile, "repeat");
          if (pattern) {
            ctx.save();
            ctx.globalAlpha = 0.16;
            ctx.fillStyle = pattern;
            ctx.fillRect(0, 0, width, height);
            ctx.restore();
          }
        }

        const blob = await canvas.convertToBlob({
          type: "image/jpeg",
          quality: 0.85,
        });
        const bytes = new Uint8Array(await blob.arrayBuffer());
        if (bytes.length >= 4 && bytes[0] === 0xff && bytes[1] === 0xd8) {
          return { bytes, generator: "OffscreenCanvas JPEG q=0.85" };
        }
      }
    } catch (_err) {
      // Fall through to deterministic pure-JS baseline JPEG encoder.
    }
  }

  return {
    bytes: buildMinimalBaselineJpeg(width, height),
    generator: "Pure-JS baseline JPEG fallback",
  };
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

    if (type === "bench_synthetic_jpeg") {
      const width = msg.width;
      const height = msg.height;
      const label = msg.label || `${width}x${height} Opaque Photo JPEG`;
      self.postMessage({
        type: "bench_status",
        id,
        status: `Synthesizing deterministic ${width} x ${height} opaque photo JPEG...`,
      });
      const tGen = performance.now();
      const { bytes, generator } = await buildSyntheticPhotoJpeg(width, height);
      const genMs = performance.now() - tGen;
      self.postMessage({
        type: "bench_status",
        id,
        status: `Generated ${(bytes.byteLength / (1024 * 1024)).toFixed(2)} MB JPEG (${generator}) in ${genMs.toFixed(0)} ms. Running WASM benchmark...`,
      });
      const result = runBenchSuite(
        mod,
        initOutput,
        bytes,
        label,
        `synthetic_photo_${width}x${height}.jpg`,
        "image/jpeg"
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
