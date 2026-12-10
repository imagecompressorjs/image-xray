const worker = new Worker("./worker.js", { type: "module" });

const els = {
  dropzone: document.getElementById("dropzone"),
  fileInput: document.getElementById("file-input"),
  fileName: document.getElementById("file-name"),
  btnSampleAlpha: document.getElementById("btn-sample-alpha"),
  btnSampleExif: document.getElementById("btn-sample-exif"),
  modeDesign: document.getElementById("mode-design"),
  modeAi: document.getElementById("mode-ai"),
  busyLine: document.getElementById("busy-line"),
  errorBanner: document.getElementById("error-banner"),
  errorCode: document.getElementById("error-code"),
  errorMessage: document.getElementById("error-message"),
  workspace: document.getElementById("workspace"),
  metricDims: document.getElementById("metric-dims"),
  metricSize: document.getElementById("metric-size"),
  metricTime: document.getElementById("metric-time"),
  btnDownload: document.getElementById("btn-download"),
  findingsList: document.getElementById("findings-list"),
  findingsClean: document.getElementById("findings-clean"),
  revealBar: document.getElementById("reveal-bar"),
  toggleReveal: document.getElementById("toggle-reveal"),
  beforeMeta: document.getElementById("before-meta"),
  afterMeta: document.getElementById("after-meta"),
  beforeImg: document.getElementById("before-img"),
  beforeCanvas: document.getElementById("before-canvas"),
  afterImg: document.getElementById("after-img"),
  afterCanvas: document.getElementById("after-canvas"),
  afterBlocked: document.getElementById("after-blocked"),
  rawJson: document.getElementById("raw-json"),
};

const state = {
  mode: "design_clean",
  filename: "",
  mime: "image/png",
  inputBytes: null,
  cleanedBytes: null,
  report: null,
  elapsedMs: null,
  activeJobId: 0,
  activeRevealId: 0,
  beforeUrl: null,
  afterUrl: null,
};

function formatBytes(n) {
  if (n < 1024) {
    return `${n} B`;
  }
  if (n < 1024 * 1024) {
    return `${(n / 1024).toFixed(1)} KB`;
  }
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

function setBusy(isBusy) {
  els.busyLine.hidden = !isBusy;
  els.btnSampleAlpha.disabled = isBusy;
  els.btnSampleExif.disabled = isBusy;
}

function showError(err) {
  if (!err) {
    els.errorBanner.hidden = true;
    els.errorCode.textContent = "";
    els.errorMessage.textContent = "";
    return;
  }
  els.errorCode.textContent = err.code || "ERROR";
  els.errorMessage.textContent = err.message || "Unexpected error";
  els.errorBanner.hidden = false;
}

function revokeUrl(key) {
  if (state[key]) {
    URL.revokeObjectURL(state[key]);
    state[key] = null;
  }
}

function updateModeButtons() {
  const isDesign = state.mode === "design_clean";
  els.modeDesign.classList.toggle("is-active", isDesign);
  els.modeDesign.setAttribute("aria-pressed", String(isDesign));
  els.modeAi.classList.toggle("is-active", !isDesign);
  els.modeAi.setAttribute("aria-pressed", String(!isDesign));
}

function formatConflict(conflict) {
  if (typeof conflict === "string") {
    return conflict;
  }
  if (conflict && typeof conflict === "object") {
    if (conflict.SrgbWithNonCanonicalGama) {
      return `SrgbWithNonCanonicalGama (gAMA=${conflict.SrgbWithNonCanonicalGama.gama})`;
    }
    if (conflict.DuplicateColorChunk) {
      const info = conflict.DuplicateColorChunk;
      const tag = Array.isArray(info.chunk_type)
        ? String.fromCharCode(...info.chunk_type)
        : String(info.chunk_type);
      return `DuplicateColorChunk (${tag} x${info.count})`;
    }
  }
  return JSON.stringify(conflict);
}

function formatCicp(c) {
  return `[${c.colour_primaries}, ${c.transfer_characteristics}, ${c.matrix_coefficients}, ${c.video_full_range_flag}]`;
}

function buildTriggeredFindings(report) {
  const f = report.forensics;
  const x = report.xray;
  const findings = [];

  if (f.trailing_bytes > 0) {
    findings.push({
      label: "Trailing Bytes",
      detail: `${f.trailing_bytes.toLocaleString()} B after container end`,
      isError: false,
    });
  }

  if (x.zero_alpha_non_uniform_rgb_count > 0) {
    findings.push({
      label: "Hidden Alpha=0 RGB",
      detail: `${x.zero_alpha_non_uniform_rgb_pct.toFixed(1)}% (${x.zero_alpha_non_uniform_rgb_count.toLocaleString()} px)`,
      isError: false,
    });
  }

  if (f.exif_orientation !== 1) {
    findings.push({
      label: "EXIF Orientation != 1",
      detail: `Orientation=${f.exif_orientation} (raw ${f.raw_width}x${f.raw_height} -> upright ${f.oriented_width}x${f.oriented_height})`,
      isError: false,
    });
  }

  if (f.icc_is_non_srgb) {
    findings.push({
      label: "Non-sRGB ICC Profile",
      detail: `${formatBytes(f.icc_profile_bytes)} (baked to sRGB)`,
      isError: false,
    });
  }

  if (Array.isArray(f.color_conflicts) && f.color_conflicts.length > 0) {
    findings.push({
      label: "Conflicting Color Chunks",
      detail: f.color_conflicts.map(formatConflict).join(", "),
      isError: false,
    });
  }

  if (f.has_hdr_cicp) {
    const activeCicp =
      f.cicp && (f.cicp.transfer_characteristics === 16 || f.cicp.transfer_characteristics === 18)
        ? f.cicp
        : f.icc_cicp;
    const codeText = activeCicp ? `cICP ${formatCicp(activeCicp)}` : "HDR transfer";
    findings.push({
      label: "HDR cICP Fail-Closed",
      detail: `${codeText} (refused to prevent silent tone-map destruction)`,
      isError: true,
    });
  }

  if (f.is_apng) {
    findings.push({
      label: "APNG",
      detail: "Animated PNG chunks detected (static frame only)",
      isError: false,
    });
  }

  if (f.has_jpeg_mpf) {
    findings.push({
      label: "JPEG APP2 MPF",
      detail: "Multi-Picture Format segment detected",
      isError: false,
    });
  }

  if (f.is_indexed_plte_trns) {
    findings.push({
      label: "Indexed PLTE+tRNS",
      detail: "Palette transparency expanded to straight RGBA",
      isError: false,
    });
  }

  return findings;
}

function isTransparentPng(report) {
  if (!report) {
    return false;
  }
  const f = report.forensics;
  const x = report.xray;
  if (f.format !== "Png") {
    return false;
  }
  return (
    x.zero_alpha_pixel_count > 0 ||
    x.has_semi_transparent_pixels ||
    f.has_trns ||
    f.png_color_type === 4 ||
    f.png_color_type === 6
  );
}

function paintCanvas(canvas, rgbaBytes, width, height) {
  const expected = width * height * 4;
  if (!rgbaBytes || rgbaBytes.byteLength !== expected) {
    canvas.hidden = true;
    return false;
  }
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext("2d");
  const clamped = new Uint8ClampedArray(
    rgbaBytes.buffer,
    rgbaBytes.byteOffset,
    rgbaBytes.byteLength
  );
  ctx.putImageData(new ImageData(clamped, width, height), 0, 0);
  canvas.hidden = false;
  return true;
}

function setStandardPreviews() {
  revokeUrl("beforeUrl");
  revokeUrl("afterUrl");

  els.beforeCanvas.hidden = true;
  els.afterCanvas.hidden = true;

  if (state.inputBytes) {
    const beforeBlob = new Blob([state.inputBytes], { type: state.mime });
    state.beforeUrl = URL.createObjectURL(beforeBlob);
    els.beforeImg.src = state.beforeUrl;
    els.beforeImg.hidden = false;
  } else {
    els.beforeImg.hidden = true;
  }

  if (state.cleanedBytes) {
    const afterBlob = new Blob([state.cleanedBytes], { type: "image/png" });
    state.afterUrl = URL.createObjectURL(afterBlob);
    els.afterImg.src = state.afterUrl;
    els.afterImg.hidden = false;
    els.afterBlocked.hidden = true;
  } else {
    els.afterImg.hidden = true;
    els.afterBlocked.hidden = false;
  }
}

function requestRevealBuffers() {
  if (!state.inputBytes || !state.report) {
    return;
  }
  const revealId = ++state.activeRevealId;
  const origCopy = new Uint8Array(state.inputBytes);
  const transfers = [origCopy.buffer];
  let cleanCopy = null;
  if (state.cleanedBytes) {
    cleanCopy = new Uint8Array(state.cleanedBytes);
    transfers.push(cleanCopy.buffer);
  }
  worker.postMessage(
    {
      type: "reveal",
      id: revealId,
      originalBytes: origCopy,
      cleanedBytes: cleanCopy,
    },
    transfers
  );
}

function renderResult(msg) {
  state.report = msg.report;
  state.cleanedBytes = msg.cleanedBytes || null;
  state.elapsedMs = typeof msg.elapsedMs === "number" ? msg.elapsedMs : null;

  showError(msg.ok ? null : msg.error);

  if (!state.report) {
    els.workspace.hidden = true;
    els.btnDownload.disabled = true;
    return;
  }

  els.workspace.hidden = false;
  const f = state.report.forensics;
  const x = state.report.xray;

  els.metricDims.textContent = `${x.width} x ${x.height}`;

  const inLen = state.inputBytes ? state.inputBytes.byteLength : f.file_bytes;
  if (state.cleanedBytes) {
    const outLen = state.cleanedBytes.byteLength;
    const deltaPct = inLen > 0 ? ((outLen - inLen) / inLen) * 100 : 0;
    const sign = deltaPct > 0 ? "+" : "";
    els.metricSize.textContent = `${formatBytes(inLen)} -> ${formatBytes(outLen)} (${sign}${deltaPct.toFixed(1)}%)`;
    els.btnDownload.disabled = false;
  } else {
    els.metricSize.textContent = `${formatBytes(inLen)} -> Blocked`;
    els.btnDownload.disabled = true;
  }

  els.metricTime.textContent =
    state.elapsedMs !== null ? `${state.elapsedMs.toFixed(1)} ms` : "n/a";

  els.beforeMeta.textContent = `${f.format} ${formatBytes(inLen)}`;
  els.afterMeta.textContent = state.cleanedBytes
    ? `${state.mode === "ai_safe_export" ? "AI-Safe PNG" : "Design Clean PNG"} ${formatBytes(state.cleanedBytes.byteLength)}`
    : "Blocked";

  // Render triggered findings only
  const findings = buildTriggeredFindings(state.report);
  els.findingsList.replaceChildren();
  if (findings.length === 0) {
    els.findingsClean.hidden = false;
  } else {
    els.findingsClean.hidden = true;
    for (const item of findings) {
      const badge = document.createElement("div");
      badge.className = item.isError ? "finding-badge is-error" : "finding-badge";
      const label = document.createElement("span");
      label.className = "finding-label";
      label.textContent = item.label + ":";
      const detail = document.createElement("span");
      detail.className = "finding-detail";
      detail.textContent = item.detail;
      badge.append(label, detail);
      els.findingsList.append(badge);
    }
  }

  // Show reveal toggle only for transparent PNGs
  const showReveal = isTransparentPng(state.report);
  els.revealBar.hidden = !showReveal;
  if (!showReveal) {
    els.toggleReveal.checked = false;
  }

  els.rawJson.textContent = JSON.stringify(state.report, null, 2);

  setStandardPreviews();
  if (showReveal && els.toggleReveal.checked) {
    requestRevealBuffers();
  }
}

function runCurrentFile() {
  if (!state.inputBytes) {
    return;
  }
  const jobId = ++state.activeJobId;
  setBusy(true);
  showError(null);
  const copy = new Uint8Array(state.inputBytes);
  worker.postMessage(
    {
      type: "process",
      id: jobId,
      bytes: copy,
      mode: state.mode,
    },
    [copy.buffer]
  );
}

function loadUserFile(file) {
  if (!file) {
    return;
  }
  state.filename = file.name || "image";
  state.mime = file.type || (state.filename.toLowerCase().endsWith(".png") ? "image/png" : "image/jpeg");
  els.fileName.textContent = `${state.filename} (${formatBytes(file.size)})`;

  const reader = new FileReader();
  reader.onload = () => {
    state.inputBytes = new Uint8Array(reader.result);
    runCurrentFile();
  };
  reader.onerror = () => {
    showError({ code: "FILE_READ_ERROR", message: "Could not read selected file." });
  };
  reader.readAsArrayBuffer(file);
}

function loadSample(sampleName) {
  const jobId = ++state.activeJobId;
  setBusy(true);
  showError(null);
  worker.postMessage({
    type: "sample",
    id: jobId,
    sample: sampleName,
    mode: state.mode,
  });
}

worker.addEventListener("message", (event) => {
  const msg = event.data;
  if (!msg || typeof msg !== "object") {
    return;
  }

  if (msg.type === "process_result") {
    if (msg.id !== state.activeJobId) {
      return;
    }
    setBusy(false);
    renderResult(msg);
    return;
  }

  if (msg.type === "sample_result") {
    if (msg.id !== state.activeJobId) {
      return;
    }
    setBusy(false);
    if (msg.inputBytes) {
      state.inputBytes = msg.inputBytes;
      state.filename = msg.filename || "sample.png";
      state.mime = msg.mime || "image/png";
      els.fileName.textContent = `${state.filename} (${formatBytes(msg.inputBytes.byteLength)})`;
    }
    renderResult(msg);
    return;
  }

  if (msg.type === "reveal_result") {
    if (msg.id !== state.activeRevealId || !els.toggleReveal.checked || !state.report) {
      return;
    }
    if (!msg.ok) {
      showError(msg.error);
      els.toggleReveal.checked = false;
      setStandardPreviews();
      return;
    }
    const w = state.report.xray.width;
    const h = state.report.xray.height;
    if (paintCanvas(els.beforeCanvas, msg.originalRgba, w, h)) {
      els.beforeImg.hidden = true;
    }
    if (msg.cleanedRgba && paintCanvas(els.afterCanvas, msg.cleanedRgba, w, h)) {
      els.afterImg.hidden = true;
      els.afterBlocked.hidden = true;
    } else if (!state.cleanedBytes) {
      els.afterCanvas.hidden = true;
      els.afterImg.hidden = true;
      els.afterBlocked.hidden = false;
    }
  }
});

worker.addEventListener("error", (event) => {
  setBusy(false);
  showError({
    code: "WORKER_ERROR",
    message: event.message || "Web Worker execution failed.",
  });
});

// File picker & drag-and-drop wiring
els.dropzone.addEventListener("click", () => els.fileInput.click());
els.dropzone.addEventListener("keydown", (event) => {
  if (event.key === "Enter" || event.key === " ") {
    event.preventDefault();
    els.fileInput.click();
  }
});
els.fileInput.addEventListener("change", () => {
  if (els.fileInput.files && els.fileInput.files.length > 0) {
    loadUserFile(els.fileInput.files[0]);
    els.fileInput.value = "";
  }
});

for (const evName of ["dragenter", "dragover"]) {
  els.dropzone.addEventListener(evName, (event) => {
    event.preventDefault();
    els.dropzone.classList.add("is-dragover");
  });
}
for (const evName of ["dragleave", "drop"]) {
  els.dropzone.addEventListener(evName, (event) => {
    event.preventDefault();
    els.dropzone.classList.remove("is-dragover");
  });
}
els.dropzone.addEventListener("drop", (event) => {
  const files = event.dataTransfer && event.dataTransfer.files;
  if (files && files.length > 0) {
    loadUserFile(files[0]);
  }
});

// Built-in sample buttons
els.btnSampleAlpha.addEventListener("click", () => loadSample("hidden_alpha_png"));
els.btnSampleExif.addEventListener("click", () => loadSample("rotated_exif_jpeg"));

// Mode switch
function setMode(nextMode) {
  if (state.mode === nextMode) {
    return;
  }
  state.mode = nextMode;
  updateModeButtons();
  if (state.inputBytes) {
    runCurrentFile();
  }
}
els.modeDesign.addEventListener("click", () => setMode("design_clean"));
els.modeAi.addEventListener("click", () => setMode("ai_safe_export"));

// Hidden-Alpha Reveal Toggle
els.toggleReveal.addEventListener("change", () => {
  if (els.toggleReveal.checked) {
    requestRevealBuffers();
  } else {
    setStandardPreviews();
  }
});

// Download Cleaned PNG
els.btnDownload.addEventListener("click", () => {
  if (!state.cleanedBytes) {
    return;
  }
  const base = (state.filename || "cleaned").replace(/\.[^.]+$/, "");
  const suffix = state.mode === "ai_safe_export" ? "ai_safe" : "design_clean";
  const blob = new Blob([state.cleanedBytes], { type: "image/png" });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = `${base}.${suffix}.png`;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
});

window.addEventListener("beforeunload", () => {
  revokeUrl("beforeUrl");
  revokeUrl("afterUrl");
});
