let wasmModulePromise = null;

async function ensureWasm() {
  if (!wasmModulePromise) {
    wasmModulePromise = (async () => {
      try {
        const mod = await import("./pkg/mvf_wasm.js");
        await mod.default();
        return mod;
      } catch (err) {
        wasmModulePromise = null;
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
  return wasmModulePromise;
}

function normalizeError(err, fallbackCode = "WASM_ERROR") {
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

function toTransferableBytes(u8) {
  if (
    u8 instanceof Uint8Array &&
    u8.byteOffset === 0 &&
    u8.byteLength === u8.buffer.byteLength
  ) {
    return u8;
  }
  return new Uint8Array(u8);
}

function runPreflightInspectAndClean(wasm, bytes, mode, filename, expectedMime) {
  const preflightOpts = {};
  if (filename) {
    preflightOpts.filename = filename;
  }
  if (expectedMime) {
    preflightOpts.expectedMime = expectedMime;
  }

  const tPreflight = performance.now();
  try {
    wasm.preflight(bytes, preflightOpts);
  } catch (err) {
    const preflightMs = performance.now() - tPreflight;
    return {
      ok: false,
      stage: "preflight",
      error: normalizeError(err),
      report: null,
      cleanedBytes: null,
      preflightMs,
      inspectMs: null,
      cleanMs: null,
    };
  }
  const preflightMs = performance.now() - tPreflight;

  const tInspect = performance.now();
  let inspectReport;
  try {
    inspectReport = wasm.inspect(bytes, preflightOpts);
  } catch (err) {
    const inspectMs = performance.now() - tInspect;
    return {
      ok: false,
      stage: "inspect",
      error: normalizeError(err),
      report: null,
      cleanedBytes: null,
      preflightMs,
      inspectMs,
      cleanMs: null,
    };
  }
  const inspectMs = performance.now() - tInspect;

  const tClean = performance.now();
  try {
    const cleaned =
      mode === "ai_safe_export"
        ? wasm.ai_safe_export(bytes)
        : wasm.design_clean(bytes);
    const cleanMs = performance.now() - tClean;

    // Collect full v1.2 three-phase report (including sanitization.removed_categories)
    // via clean_raw_pixels and always free SanitizedPixels in finally.
    let finalReport = inspectReport;
    let rawHandle = null;
    try {
      const rawOpts = { mode };
      if (filename) {
        rawOpts.filename = filename;
      }
      if (expectedMime) {
        rawOpts.expectedMime = expectedMime;
      }
      rawHandle = wasm.clean_raw_pixels(bytes, rawOpts);
      finalReport = rawHandle.report();
    } finally {
      if (rawHandle) {
        rawHandle.free();
      }
    }

    return {
      ok: true,
      stage: "done",
      error: null,
      report: finalReport,
      cleanedBytes: toTransferableBytes(cleaned),
      preflightMs,
      inspectMs,
      cleanMs,
    };
  } catch (err) {
    const cleanMs = performance.now() - tClean;
    return {
      ok: false,
      stage: "clean",
      error: normalizeError(err),
      report: inspectReport,
      cleanedBytes: null,
      preflightMs,
      inspectMs,
      cleanMs,
    };
  }
}

self.addEventListener("message", async (event) => {
  const msg = event.data;
  if (!msg || typeof msg !== "object") {
    return;
  }

  const { id, type } = msg;

  try {
    const wasm = await ensureWasm();

    if (type === "process") {
      const inputBytes =
        msg.bytes instanceof Uint8Array ? msg.bytes : new Uint8Array(msg.bytes);
      const res = runPreflightInspectAndClean(
        wasm,
        inputBytes,
        msg.mode,
        msg.filename || "",
        msg.mime || ""
      );
      const transfers = res.cleanedBytes ? [res.cleanedBytes.buffer] : [];
      self.postMessage({ type: "process_result", id, ...res }, transfers);
      return;
    }

    if (type === "sample") {
      let sampleRaw;
      let filename;
      let mime;
      if (msg.sample === "rotated_exif_jpeg") {
        sampleRaw = wasm.sample_rotated_exif_jpeg();
        filename = "sample_rotated_exif.jpg";
        mime = "image/jpeg";
      } else {
        sampleRaw = wasm.sample_hidden_alpha_png();
        filename = "sample_hidden_alpha.png";
        mime = "image/png";
      }

      const res = runPreflightInspectAndClean(
        wasm,
        sampleRaw,
        msg.mode,
        filename,
        mime
      );
      const inputBytes = toTransferableBytes(sampleRaw);
      const transfers = [inputBytes.buffer];
      if (res.cleanedBytes) {
        transfers.push(res.cleanedBytes.buffer);
      }

      self.postMessage(
        {
          type: "sample_result",
          id,
          filename,
          mime,
          inputBytes,
          ...res,
        },
        transfers
      );
      return;
    }

    if (type === "reveal") {
      const origInput =
        msg.originalBytes instanceof Uint8Array
          ? msg.originalBytes
          : new Uint8Array(msg.originalBytes);
      const originalRgba = toTransferableBytes(wasm.reveal_raw_rgba(origInput));
      const transfers = [originalRgba.buffer];

      let cleanedRgba = null;
      if (msg.cleanedBytes) {
        const cleanInput =
          msg.cleanedBytes instanceof Uint8Array
            ? msg.cleanedBytes
            : new Uint8Array(msg.cleanedBytes);
        cleanedRgba = toTransferableBytes(wasm.reveal_raw_rgba(cleanInput));
        transfers.push(cleanedRgba.buffer);
      }

      self.postMessage(
        {
          type: "reveal_result",
          id,
          ok: true,
          error: null,
          originalRgba,
          cleanedRgba,
        },
        transfers
      );
    }
  } catch (err) {
    const normalized = normalizeError(err);
    const replyType =
      type === "reveal"
        ? "reveal_result"
        : type === "sample"
        ? "sample_result"
        : "process_result";
    self.postMessage({
      type: replyType,
      id,
      ok: false,
      stage: "init",
      error: normalized,
      report: null,
      cleanedBytes: null,
      preflightMs: null,
      inspectMs: null,
      cleanMs: null,
      originalRgba: null,
      cleanedRgba: null,
    });
  }
});
