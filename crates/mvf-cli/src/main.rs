use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mvf_core::{
    ai_safe_export, clean_raw_pixels, design_clean, inspect, synthetic, AiSafeOptions, CleanMode,
    InspectOptions, LimitsConfig, RawCleanOptions,
};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

const DEFAULT_WORKERS: usize = 4;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const WORKER_RLIMIT_AS_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB virtual address ceiling
const SYNTHETIC_DIR: &str = "/tmp/mvf_synthetic";
const SYNTHETIC_CORPUS_NAME: &str = "SyntheticAdversarial";
const PROGRESS_FILE_INTERVAL: usize = 50;
const PROGRESS_TIME_INTERVAL_SECS: u64 = 5;

#[derive(Debug, Clone)]
struct CliArgs {
    worker_mode: bool,
    dump_golden: bool,
    corpora: Vec<(String, PathBuf)>,
    include_synthetic: bool,
    workers: usize,
    timeout_secs: u64,
    out_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkerRequest {
    path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ForensicFacts {
    trailing_bytes: usize,
    has_hidden_alpha0_rgb: bool,
    hidden_alpha0_rgb_pct: f64,
    semi_transparent_pixels: u64,
    is_indexed_plte_trns: bool,
    is_apng: bool,
    has_jpeg_mpf: bool,
    exif_orientation: u8,
    icc_is_non_srgb: bool,
    icc_profile_bytes: usize,
    has_hdr_cicp: bool,
    hdr_transfer_code: u8,
    color_conflict_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum FileOutcome {
    CleanedOk,
    RejectedGuard,
    DecodeErr,
    Panic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IdempFailureInfo {
    reason: String,
    detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkerResponse {
    outcome: FileOutcome,
    reason_code: Option<String>,
    error_detail: Option<String>,
    orig_bytes: usize,
    dc_out_bytes: usize,
    dc_idempotent: bool,
    ai_idempotent: bool,
    #[serde(default)]
    idemp_failures: Vec<IdempFailureInfo>,
    #[allow(dead_code)]
    dc_pass1_ms: Option<f64>,
    #[allow(dead_code)]
    total_harness_ms: f64,
    ms_per_mp: Option<f64>,
    worker_peak_rss_mb: f64,
    facts: Option<ForensicFacts>,
}

#[derive(Debug, Clone)]
struct Job {
    corpus: String,
    path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FailureRecord {
    corpus: String,
    path: String,
    reason: String,
    detail: String,
}

#[derive(Debug, Clone, Default)]
struct CorpusAccumulator {
    files: usize,
    cleaned_ok: usize,
    rejected_guard: usize,
    decode_err: usize,
    panics_crashes: usize,
    dc_idem_pass: usize,
    ai_idem_pass: usize,
    peak_rss_mb: f64,
    ms_per_mp_samples: Vec<f64>,
    orig_bytes_cleaned: u64,
    dc_bytes_cleaned: u64,
}

#[derive(Debug, Clone, Default)]
struct ForensicSummaryAcc {
    inspected_files: usize,
    trailing_files: usize,
    trailing_max: usize,
    hidden_alpha0_files: usize,
    hidden_alpha0_max_pct: f64,
    semi_alpha_files: usize,
    semi_alpha_max_px: u64,
    indexed_plte_trns_files: usize,
    apng_files: usize,
    jpeg_mpf_files: usize,
    exif_orient_ne1_files: usize,
    exif_orient_max: u8,
    non_srgb_icc_files: usize,
    non_srgb_icc_max_bytes: usize,
    hdr_cicp_files: usize,
    hdr_cicp_max_transfer: u8,
    color_conflict_files: usize,
    color_conflict_max: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Table1Row {
    corpus: String,
    files: usize,
    cleaned_ok: usize,
    rejected_guard: usize,
    decode_err: usize,
    panics_crashes: usize,
    idemp_dc_pct: f64,
    idemp_ai_pct: f64,
    peak_rss_mb: f64,
    med_ms_per_mp: f64,
    p95_ms_per_mp: f64,
    dc_size_delta_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Table2Row {
    anomaly_fact: String,
    file_count: usize,
    prevalence_pct: f64,
    max_observed: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Table3Row {
    reason_code: String,
    count: usize,
    sample_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AuditReport {
    workers: usize,
    timeout_secs: u64,
    global_peak_rss_mb: f64,
    inspected_files: usize,
    table1_health: Vec<Table1Row>,
    table2_forensics: Vec<Table2Row>,
    table3_errors: Vec<Table3Row>,
}

struct ReasonBucket {
    count: usize,
    samples: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProgressKind {
    Ok,
    Guard,
    Err,
    Crash,
}

struct ProgressState {
    total_files: usize,
    completed: usize,
    ok: usize,
    guard: usize,
    err: usize,
    crash: usize,
    last_corpus: String,
    started_at: Instant,
    last_reported_completed: usize,
    last_reported_at: Instant,
}

impl ProgressState {
    fn new(total_files: usize) -> Self {
        let now = Instant::now();
        Self {
            total_files,
            completed: 0,
            ok: 0,
            guard: 0,
            err: 0,
            crash: 0,
            last_corpus: String::new(),
            started_at: now,
            last_reported_completed: 0,
            last_reported_at: now,
        }
    }

    fn record_and_maybe_print(&mut self, corpus: &str, kind: ProgressKind) {
        self.completed = self.completed.saturating_add(1);
        match kind {
            ProgressKind::Ok => self.ok += 1,
            ProgressKind::Guard => self.guard += 1,
            ProgressKind::Err => self.err += 1,
            ProgressKind::Crash => self.crash += 1,
        }
        self.last_corpus.clear();
        self.last_corpus.push_str(corpus);

        let files_since = self.completed.saturating_sub(self.last_reported_completed);
        let time_since = self.last_reported_at.elapsed();
        if files_since >= PROGRESS_FILE_INTERVAL
            || time_since >= Duration::from_secs(PROGRESS_TIME_INTERVAL_SECS)
        {
            self.print_line();
            self.last_reported_completed = self.completed;
            self.last_reported_at = Instant::now();
        }
    }

    fn print_final_if_needed(&mut self) {
        if self.completed > self.last_reported_completed || self.total_files == 0 {
            self.print_line();
            self.last_reported_completed = self.completed;
            self.last_reported_at = Instant::now();
        }
    }

    fn print_line(&self) {
        let pct = if self.total_files > 0 {
            (self.completed as f64 / self.total_files as f64) * 100.0
        } else {
            100.0
        };
        let elapsed_secs = self.started_at.elapsed().as_secs_f64();
        let rate = if elapsed_secs > 1e-6 && self.completed > 0 {
            self.completed as f64 / elapsed_secs
        } else {
            0.0
        };
        let remaining = self.total_files.saturating_sub(self.completed);
        let eta_str = if remaining == 0 {
            "0s".to_string()
        } else if rate >= 0.05 && rate.is_finite() {
            let eta_secs = ((remaining as f64) / rate).round() as u64;
            format!("{}s", eta_secs)
        } else {
            "--".to_string()
        };
        let corpus_label = if self.last_corpus.is_empty() {
            "-"
        } else {
            self.last_corpus.as_str()
        };
        eprintln!(
            "[Progress] {}/{} ({:.1}%) | Corpus: {} | OK: {} | Guard: {} | Err: {} | Crash: {} | {:.1} img/s | ETA: {}",
            self.completed,
            self.total_files,
            pct,
            corpus_label,
            self.ok,
            self.guard,
            self.err,
            self.crash,
            rate,
            eta_str
        );
    }
}

struct SharedState {
    corpora: BTreeMap<String, CorpusAccumulator>,
    forensics: ForensicSummaryAcc,
    reasons: BTreeMap<String, ReasonBucket>,
    failures: Vec<FailureRecord>,
    global_peak_rss_mb: f64,
    progress: ProgressState,
}

fn print_usage() {
    eprintln!(
        "Usage: mvf-cli [OPTIONS]\n\
         Options:\n\
           --corpus <name>=<dir>   Add an image corpus directory (repeatable)\n\
           --include-synthetic     Generate and audit the SyntheticAdversarial corpus in /tmp/mvf_synthetic\n\
           --dump-golden           Emit deterministic synthetic golden SHA-256 + metadata JSON to stdout\n\
           --workers <N>           Number of isolated child worker processes (default: 4)\n\
           --timeout-secs <N>      Per-file timeout watchdog in seconds (default: 30)\n\
           --out-dir <dir>         Output directory for report.json, report.md, failures.jsonl (default: ./mvf_out)\n\
           --worker-mode           Internal flag used by spawned worker subprocesses"
    );
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = env::args().skip(1);
    let mut worker_mode = false;
    let mut dump_golden = false;
    let mut corpora = Vec::new();
    let mut include_synthetic = false;
    let mut workers = DEFAULT_WORKERS;
    let mut timeout_secs = DEFAULT_TIMEOUT_SECS;
    let mut out_dir = PathBuf::from("./mvf_out");

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--worker-mode" => worker_mode = true,
            "--dump-golden" => dump_golden = true,
            "--include-synthetic" => include_synthetic = true,
            "--corpus" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--corpus requires <name>=<dir>".to_string())?;
                let (name, dir) = val
                    .split_once('=')
                    .ok_or_else(|| format!("--corpus value '{}' must have format <name>=<dir>", val))?;
                if name.is_empty() || dir.is_empty() {
                    return Err(format!("invalid --corpus specification '{}'", val));
                }
                corpora.push((name.to_string(), PathBuf::from(dir)));
            }
            "--workers" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--workers requires a positive integer".to_string())?;
                workers = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --workers value '{}'", val))?;
                if workers == 0 {
                    return Err("--workers must be >= 1".to_string());
                }
            }
            "--timeout-secs" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--timeout-secs requires a positive integer".to_string())?;
                timeout_secs = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --timeout-secs value '{}'", val))?;
                if timeout_secs == 0 {
                    return Err("--timeout-secs must be >= 1".to_string());
                }
            }
            "--out-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--out-dir requires a directory path".to_string())?;
                out_dir = PathBuf::from(val);
            }
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => {
                return Err(format!("unknown argument '{}'", other));
            }
        }
    }

    Ok(CliArgs {
        worker_mode,
        dump_golden,
        corpora,
        include_synthetic,
        workers,
        timeout_secs,
        out_dir,
    })
}

#[cfg(unix)]
fn apply_worker_rlimit_as(bytes: u64) {
    unsafe {
        let mut cur = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_AS, &mut cur) == 0 {
            let target = bytes as libc::rlim_t;
            let new_cur = if cur.rlim_max == libc::RLIM_INFINITY {
                target
            } else {
                target.min(cur.rlim_max)
            };
            let rl = libc::rlimit {
                rlim_cur: new_cur,
                rlim_max: cur.rlim_max,
            };
            let _ = libc::setrlimit(libc::RLIMIT_AS, &rl);
        }
    }
}

#[cfg(not(unix))]
fn apply_worker_rlimit_as(_bytes: u64) {}

/// Reads Linux `/proc/<pid>/status` `VmHWM` (peak resident set size) in MiB.
fn read_proc_vm_hwm_mb(pid: u32) -> f64 {
    let status_path = format!("/proc/{}/status", pid);
    let content = match fs::read_to_string(status_path) {
        Ok(c) => c,
        Err(_) => return 0.0,
    };
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kb_str = rest.split_whitespace().next().unwrap_or("0");
            if let Ok(kb) = kb_str.parse::<f64>() {
                return kb / 1024.0;
            }
        }
    }
    0.0
}

#[cfg(unix)]
fn getrusage_children_maxrss_mb() -> f64 {
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) == 0 {
            let raw = usage.ru_maxrss as f64;
            #[cfg(target_os = "macos")]
            {
                return raw / (1024.0 * 1024.0);
            }
            #[cfg(not(target_os = "macos"))]
            {
                return raw / 1024.0;
            }
        }
    }
    0.0
}

#[cfg(not(unix))]
fn getrusage_children_maxrss_mb() -> f64 {
    0.0
}

#[cfg(unix)]
fn classify_crash_status(status: ExitStatus) -> (&'static str, String) {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(9) => ("OomKill", "worker killed by SIGKILL (signal 9)".to_string()),
        Some(sig) => ("Crash", format!("worker terminated by signal {}", sig)),
        None => (
            "Crash",
            format!("worker exited unexpectedly with status {:?}", status.code()),
        ),
    }
}

#[cfg(not(unix))]
fn classify_crash_status(status: ExitStatus) -> (&'static str, String) {
    (
        "Crash",
        format!("worker exited unexpectedly with status {:?}", status.code()),
    )
}

fn first_diff_offset(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .zip(b.iter())
        .position(|(x, y)| x != y)
        .unwrap_or_else(|| a.len().min(b.len()))
}

fn process_single_file(path_str: &str) -> WorkerResponse {
    let limits = LimitsConfig::default();
    let pid = std::process::id();
    let t_total = Instant::now();

    let meta = match fs::metadata(path_str) {
        Ok(m) => m,
        Err(e) => {
            return WorkerResponse {
                outcome: FileOutcome::DecodeErr,
                reason_code: Some("IO_ERROR".to_string()),
                error_detail: Some(e.to_string()),
                orig_bytes: 0,
                dc_out_bytes: 0,
                dc_idempotent: false,
                ai_idempotent: false,
                idemp_failures: Vec::new(),
                dc_pass1_ms: None,
                total_harness_ms: t_total.elapsed().as_secs_f64() * 1000.0,
                ms_per_mp: None,
                worker_peak_rss_mb: read_proc_vm_hwm_mb(pid),
                facts: None,
            };
        }
    };

    let file_len_u64 = meta.len();
    if file_len_u64 > limits.max_file_bytes as u64 {
        return WorkerResponse {
            outcome: FileOutcome::RejectedGuard,
            reason_code: Some("FILE_TOO_LARGE".to_string()),
            error_detail: Some(format!(
                "file size {} exceeds limit {}",
                file_len_u64, limits.max_file_bytes
            )),
            orig_bytes: file_len_u64.min(usize::MAX as u64) as usize,
            dc_out_bytes: 0,
            dc_idempotent: false,
            ai_idempotent: false,
            idemp_failures: Vec::new(),
            dc_pass1_ms: None,
            total_harness_ms: t_total.elapsed().as_secs_f64() * 1000.0,
            ms_per_mp: None,
            worker_peak_rss_mb: read_proc_vm_hwm_mb(pid),
            facts: None,
        };
    }

    let input = match fs::read(path_str) {
        Ok(b) => b,
        Err(e) => {
            return WorkerResponse {
                outcome: FileOutcome::DecodeErr,
                reason_code: Some("IO_ERROR".to_string()),
                error_detail: Some(e.to_string()),
                orig_bytes: 0,
                dc_out_bytes: 0,
                dc_idempotent: false,
                ai_idempotent: false,
                idemp_failures: Vec::new(),
                dc_pass1_ms: None,
                total_harness_ms: t_total.elapsed().as_secs_f64() * 1000.0,
                ms_per_mp: None,
                worker_peak_rss_mb: read_proc_vm_hwm_mb(pid),
                facts: None,
            };
        }
    };
    let orig_bytes = input.len();

    let insp = match inspect(&input, &limits, &InspectOptions::default()) {
        Ok(r) => r,
        Err(e) => {
            let outcome = if e.is_guard_rejection() {
                FileOutcome::RejectedGuard
            } else {
                FileOutcome::DecodeErr
            };
            let code = e.reason_code().to_string();
            let detail = e.to_string();
            drop(input);
            return WorkerResponse {
                outcome,
                reason_code: Some(code),
                error_detail: Some(detail),
                orig_bytes,
                dc_out_bytes: 0,
                dc_idempotent: false,
                ai_idempotent: false,
                idemp_failures: Vec::new(),
                dc_pass1_ms: None,
                total_harness_ms: t_total.elapsed().as_secs_f64() * 1000.0,
                ms_per_mp: None,
                worker_peak_rss_mb: read_proc_vm_hwm_mb(pid),
                facts: None,
            };
        }
    };

    let s = &insp.structural;
    let hdr_transfer_code = s
        .cicp
        .filter(|c| c.is_hdr_transfer())
        .or_else(|| s.icc_cicp.filter(|c| c.is_hdr_transfer()))
        .map_or(0, |c| c.transfer_characteristics);

    let (has_hidden_alpha0_rgb, hidden_alpha0_rgb_pct, semi_transparent_pixels) =
        match insp.pixel_inspection.as_ref() {
            Some(p) => (
                p.zero_alpha_non_uniform_rgb_count > 0,
                p.zero_alpha_non_uniform_rgb_pct,
                p.semi_transparent_pixel_count,
            ),
            None => (false, 0.0, 0),
        };

    let facts = ForensicFacts {
        trailing_bytes: s.trailing_bytes,
        has_hidden_alpha0_rgb,
        hidden_alpha0_rgb_pct,
        semi_transparent_pixels,
        is_indexed_plte_trns: s.has_plte_trns,
        is_apng: s.has_apng,
        has_jpeg_mpf: s.has_mpf,
        exif_orientation: s.exif_orientation,
        icc_is_non_srgb: s.has_non_srgb_icc,
        icc_profile_bytes: s.icc_profile_bytes,
        has_hdr_cicp: s.has_hdr_cicp,
        hdr_transfer_code,
        color_conflict_count: s.color_conflicts.len(),
    };
    let pixels = s.resources.pixel_count;
    drop(insp);

    let mut idemp_failures: Vec<IdempFailureInfo> = Vec::new();

    // Mode A: single-pass DesignClean Pass-1 timing + Pass-2 bit-exact idempotence check
    let t_dc1 = Instant::now();
    let (dc_out_bytes, dc_idempotent, dc_pass1_ms) = match design_clean(&input, &limits) {
        Ok(dc1) => {
            let pass1_ms = t_dc1.elapsed().as_secs_f64() * 1000.0;
            let out_len = dc1.png_bytes.len();
            let idem = match design_clean(&dc1.png_bytes, &limits) {
                Ok(dc2) => {
                    if dc2.png_bytes == dc1.png_bytes {
                        true
                    } else {
                        let diff_off = first_diff_offset(&dc1.png_bytes, &dc2.png_bytes);
                        idemp_failures.push(IdempFailureInfo {
                            reason: "IdempMismatch".to_string(),
                            detail: format!(
                                "mode=design_clean pass1_len={} pass2_len={} first_diff_offset={}",
                                out_len,
                                dc2.png_bytes.len(),
                                diff_off
                            ),
                        });
                        false
                    }
                }
                Err(e) => {
                    idemp_failures.push(IdempFailureInfo {
                        reason: "IdempPass2Err".to_string(),
                        detail: format!(
                            "mode=design_clean pass1_len={} error_code={} error={}",
                            out_len,
                            e.reason_code(),
                            e
                        ),
                    });
                    false
                }
            };
            drop(dc1);
            (out_len, idem, pass1_ms)
        }
        Err(e) => {
            let outcome = if e.is_guard_rejection() {
                FileOutcome::RejectedGuard
            } else {
                FileOutcome::DecodeErr
            };
            let code = e.reason_code().to_string();
            let detail = e.to_string();
            drop(input);
            return WorkerResponse {
                outcome,
                reason_code: Some(code),
                error_detail: Some(detail),
                orig_bytes,
                dc_out_bytes: 0,
                dc_idempotent: false,
                ai_idempotent: false,
                idemp_failures,
                dc_pass1_ms: None,
                total_harness_ms: t_total.elapsed().as_secs_f64() * 1000.0,
                ms_per_mp: None,
                worker_peak_rss_mb: read_proc_vm_hwm_mb(pid),
                facts: Some(facts),
            };
        }
    };

    // Mode B: ai_safe_export + Pass-2 bit-exact idempotence check
    let ai_opts = AiSafeOptions::default();
    let ai_idempotent = match ai_safe_export(&input, &limits, &ai_opts) {
        Ok(ai1) => {
            let pass1_len = ai1.png_bytes.len();
            let idem = match ai_safe_export(&ai1.png_bytes, &limits, &ai_opts) {
                Ok(ai2) => {
                    if ai2.png_bytes == ai1.png_bytes {
                        true
                    } else {
                        let diff_off = first_diff_offset(&ai1.png_bytes, &ai2.png_bytes);
                        idemp_failures.push(IdempFailureInfo {
                            reason: "IdempMismatch".to_string(),
                            detail: format!(
                                "mode=ai_safe_export pass1_len={} pass2_len={} first_diff_offset={}",
                                pass1_len,
                                ai2.png_bytes.len(),
                                diff_off
                            ),
                        });
                        false
                    }
                }
                Err(e) => {
                    idemp_failures.push(IdempFailureInfo {
                        reason: "IdempPass2Err".to_string(),
                        detail: format!(
                            "mode=ai_safe_export pass1_len={} error_code={} error={}",
                            pass1_len,
                            e.reason_code(),
                            e
                        ),
                    });
                    false
                }
            };
            drop(ai1);
            idem
        }
        Err(e) => {
            let outcome = if e.is_guard_rejection() {
                FileOutcome::RejectedGuard
            } else {
                FileOutcome::DecodeErr
            };
            let code = e.reason_code().to_string();
            let detail = e.to_string();
            drop(input);
            return WorkerResponse {
                outcome,
                reason_code: Some(code),
                error_detail: Some(detail),
                orig_bytes,
                dc_out_bytes,
                dc_idempotent,
                ai_idempotent: false,
                idemp_failures,
                dc_pass1_ms: Some(dc_pass1_ms),
                total_harness_ms: t_total.elapsed().as_secs_f64() * 1000.0,
                ms_per_mp: None,
                worker_peak_rss_mb: read_proc_vm_hwm_mb(pid),
                facts: Some(facts),
            };
        }
    };

    drop(input);

    let total_harness_ms = t_total.elapsed().as_secs_f64() * 1000.0;
    let megapixels = (pixels as f64) / 1_000_000.0;
    // Table 1 Med_p95_ms_MP reflects single-pass DesignClean Pass-1 throughput.
    let ms_per_mp = if megapixels > 0.0 {
        dc_pass1_ms / megapixels
    } else {
        dc_pass1_ms
    };

    WorkerResponse {
        outcome: FileOutcome::CleanedOk,
        reason_code: None,
        error_detail: None,
        orig_bytes,
        dc_out_bytes,
        dc_idempotent,
        ai_idempotent,
        idemp_failures,
        dc_pass1_ms: Some(dc_pass1_ms),
        total_harness_ms,
        ms_per_mp: Some(ms_per_mp),
        worker_peak_rss_mb: read_proc_vm_hwm_mb(pid),
        facts: Some(facts),
    }
}

fn run_worker_mode() -> io::Result<()> {
    apply_worker_rlimit_as(WORKER_RLIMIT_AS_BYTES);

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let req: WorkerRequest = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let resp = WorkerResponse {
                    outcome: FileOutcome::DecodeErr,
                    reason_code: Some("IPC_PARSE_ERROR".to_string()),
                    error_detail: Some(e.to_string()),
                    orig_bytes: 0,
                    dc_out_bytes: 0,
                    dc_idempotent: false,
                    ai_idempotent: false,
                    idemp_failures: Vec::new(),
                    dc_pass1_ms: None,
                    total_harness_ms: 0.0,
                    ms_per_mp: None,
                    worker_peak_rss_mb: read_proc_vm_hwm_mb(std::process::id()),
                    facts: None,
                };
                serde_json::to_writer(&mut out, &resp)?;
                out.write_all(b"\n")?;
                out.flush()?;
                continue;
            }
        };

        let resp = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            process_single_file(&req.path)
        })) {
            Ok(r) => r,
            Err(payload) => {
                let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown panic payload".to_string()
                };
                WorkerResponse {
                    outcome: FileOutcome::Panic,
                    reason_code: Some("PANIC".to_string()),
                    error_detail: Some(msg),
                    orig_bytes: 0,
                    dc_out_bytes: 0,
                    dc_idempotent: false,
                    ai_idempotent: false,
                    idemp_failures: Vec::new(),
                    dc_pass1_ms: None,
                    total_harness_ms: 0.0,
                    ms_per_mp: None,
                    worker_peak_rss_mb: read_proc_vm_hwm_mb(std::process::id()),
                    facts: None,
                }
            }
        };

        serde_json::to_writer(&mut out, &resp)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }

    Ok(())
}

struct ManagedWorker {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Option<String>>,
}

impl ManagedWorker {
    fn spawn(exe: &Path) -> io::Result<Self> {
        let mut child = Command::new(exe)
            .arg("--worker-mode")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "failed to open worker stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "failed to open worker stdout"))?;

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = String::new();
            loop {
                buf.clear();
                match reader.read_line(&mut buf) {
                    Ok(0) => {
                        let _ = tx.send(None);
                        break;
                    }
                    Ok(_) => {
                        if tx.send(Some(buf.clone())).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(None);
                        break;
                    }
                }
            }
        });

        Ok(Self { child, stdin, rx })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn kill_and_reap(mut self) -> Option<ExitStatus> {
        let _ = self.child.kill();
        self.child.wait().ok()
    }

    fn shutdown(mut self) {
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

fn is_candidate_image_file(path: &Path) -> bool {
    let ext = match path.extension().and_then(|e| e.to_str()) {
        Some(e) => e.to_ascii_lowercase(),
        None => return false,
    };
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "jfif" | "apng")
}

fn materialize_synthetic_corpus(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    for case in synthetic::generate_corpus() {
        let p = dir.join(case.filename);
        fs::write(p, &case.bytes)?;
    }
    Ok(())
}

fn record_reason(reasons: &mut BTreeMap<String, ReasonBucket>, code: &str, path: &str) {
    let entry = reasons
        .entry(code.to_string())
        .or_insert_with(|| ReasonBucket {
            count: 0,
            samples: Vec::new(),
        });
    entry.count += 1;
    if entry.samples.len() < 3 {
        entry.samples.push(path.to_string());
    }
}

fn record_facts(acc: &mut ForensicSummaryAcc, f: &ForensicFacts) {
    acc.inspected_files += 1;
    if f.trailing_bytes > 0 {
        acc.trailing_files += 1;
        acc.trailing_max = acc.trailing_max.max(f.trailing_bytes);
    }
    if f.has_hidden_alpha0_rgb {
        acc.hidden_alpha0_files += 1;
        if f.hidden_alpha0_rgb_pct > acc.hidden_alpha0_max_pct {
            acc.hidden_alpha0_max_pct = f.hidden_alpha0_rgb_pct;
        }
    }
    if f.semi_transparent_pixels > 0 {
        acc.semi_alpha_files += 1;
        acc.semi_alpha_max_px = acc.semi_alpha_max_px.max(f.semi_transparent_pixels);
    }
    if f.is_indexed_plte_trns {
        acc.indexed_plte_trns_files += 1;
    }
    if f.is_apng {
        acc.apng_files += 1;
    }
    if f.has_jpeg_mpf {
        acc.jpeg_mpf_files += 1;
    }
    if f.exif_orientation != 1 {
        acc.exif_orient_ne1_files += 1;
        acc.exif_orient_max = acc.exif_orient_max.max(f.exif_orientation);
    }
    if f.icc_is_non_srgb {
        acc.non_srgb_icc_files += 1;
        acc.non_srgb_icc_max_bytes = acc.non_srgb_icc_max_bytes.max(f.icc_profile_bytes);
    }
    if f.has_hdr_cicp {
        acc.hdr_cicp_files += 1;
        acc.hdr_cicp_max_transfer = acc.hdr_cicp_max_transfer.max(f.hdr_transfer_code);
    }
    if f.color_conflict_count > 0 {
        acc.color_conflict_files += 1;
        acc.color_conflict_max = acc.color_conflict_max.max(f.color_conflict_count);
    }
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn build_table1_row(name: String, acc: &CorpusAccumulator) -> Table1Row {
    let mut samples = acc.ms_per_mp_samples.clone();
    samples.sort_by(|a, b| a.total_cmp(b));
    let med = percentile_sorted(&samples, 0.50);
    let p95 = percentile_sorted(&samples, 0.95);

    let idemp_dc_pct = if acc.cleaned_ok > 0 {
        (acc.dc_idem_pass as f64 / acc.cleaned_ok as f64) * 100.0
    } else {
        100.0
    };
    let idemp_ai_pct = if acc.cleaned_ok > 0 {
        (acc.ai_idem_pass as f64 / acc.cleaned_ok as f64) * 100.0
    } else {
        100.0
    };
    let dc_size_delta_pct = if acc.orig_bytes_cleaned > 0 {
        ((acc.dc_bytes_cleaned as f64 - acc.orig_bytes_cleaned as f64)
            / acc.orig_bytes_cleaned as f64)
            * 100.0
    } else {
        0.0
    };

    Table1Row {
        corpus: name,
        files: acc.files,
        cleaned_ok: acc.cleaned_ok,
        rejected_guard: acc.rejected_guard,
        decode_err: acc.decode_err,
        panics_crashes: acc.panics_crashes,
        idemp_dc_pct,
        idemp_ai_pct,
        peak_rss_mb: acc.peak_rss_mb,
        med_ms_per_mp: med,
        p95_ms_per_mp: p95,
        dc_size_delta_pct,
    }
}

fn build_table2(acc: &ForensicSummaryAcc) -> Vec<Table2Row> {
    let denom = acc.inspected_files.max(1) as f64;
    let pct = |c: usize| (c as f64 / denom) * 100.0;

    vec![
        Table2Row {
            anomaly_fact: "Trailing Bytes".to_string(),
            file_count: acc.trailing_files,
            prevalence_pct: pct(acc.trailing_files),
            max_observed: if acc.trailing_files > 0 {
                format!("{} B", acc.trailing_max)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "Hidden Alpha=0 RGB".to_string(),
            file_count: acc.hidden_alpha0_files,
            prevalence_pct: pct(acc.hidden_alpha0_files),
            max_observed: if acc.hidden_alpha0_files > 0 {
                format!("{:.1}%", acc.hidden_alpha0_max_pct)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "Semi-Transparent Pixels".to_string(),
            file_count: acc.semi_alpha_files,
            prevalence_pct: pct(acc.semi_alpha_files),
            max_observed: if acc.semi_alpha_files > 0 {
                format!("{} px", acc.semi_alpha_max_px)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "Indexed PLTE+tRNS".to_string(),
            file_count: acc.indexed_plte_trns_files,
            prevalence_pct: pct(acc.indexed_plte_trns_files),
            max_observed: if acc.indexed_plte_trns_files > 0 {
                format!("{} files", acc.indexed_plte_trns_files)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "APNG".to_string(),
            file_count: acc.apng_files,
            prevalence_pct: pct(acc.apng_files),
            max_observed: if acc.apng_files > 0 {
                format!("{} files", acc.apng_files)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "JPEG APP2 MPF".to_string(),
            file_count: acc.jpeg_mpf_files,
            prevalence_pct: pct(acc.jpeg_mpf_files),
            max_observed: if acc.jpeg_mpf_files > 0 {
                format!("{} files", acc.jpeg_mpf_files)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "EXIF Orientation != 1".to_string(),
            file_count: acc.exif_orient_ne1_files,
            prevalence_pct: pct(acc.exif_orient_ne1_files),
            max_observed: if acc.exif_orient_ne1_files > 0 {
                format!("orient={}", acc.exif_orient_max)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "Non-sRGB ICC Profile".to_string(),
            file_count: acc.non_srgb_icc_files,
            prevalence_pct: pct(acc.non_srgb_icc_files),
            max_observed: if acc.non_srgb_icc_files > 0 {
                format!("{} B", acc.non_srgb_icc_max_bytes)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "HDR cICP (PQ=16 / HLG=18)".to_string(),
            file_count: acc.hdr_cicp_files,
            prevalence_pct: pct(acc.hdr_cicp_files),
            max_observed: if acc.hdr_cicp_files > 0 {
                format!("transfer={}", acc.hdr_cicp_max_transfer)
            } else {
                "-".to_string()
            },
        },
        Table2Row {
            anomaly_fact: "Conflicting Color Chunks".to_string(),
            file_count: acc.color_conflict_files,
            prevalence_pct: pct(acc.color_conflict_files),
            max_observed: if acc.color_conflict_files > 0 {
                format!("{} conflicts", acc.color_conflict_max)
            } else {
                "-".to_string()
            },
        },
    ]
}

fn render_markdown(report: &AuditReport) -> String {
    let mut md = String::new();
    md.push_str("# MVF Stress & Forensics Audit Report\n\n");
    md.push_str(&format!(
        "- Workers: `{}` | Per-file timeout: `{}s` | Inspected files: `{}` | Global Peak RSS: `{:.2} MB`\n\n",
        report.workers, report.timeout_secs, report.inspected_files, report.global_peak_rss_mb
    ));

    md.push_str("## Table 1: Run Health, Throughput & Idempotence\n\n");
    md.push_str("| Corpus | Files | Cleaned_OK | Rejected_Guard | Decode_Err | Panics_Crashes | Idemp_DC_Pct | Idemp_AI_Pct | Peak_RSS_MB | Med_p95_ms_MP | DC_Size_Delta_Pct |\n");
    md.push_str("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for r in &report.table1_health {
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {:.2}% | {:.2}% | {:.2} | {:.2}/{:.2} | {:+.2}% |\n",
            r.corpus,
            r.files,
            r.cleaned_ok,
            r.rejected_guard,
            r.decode_err,
            r.panics_crashes,
            r.idemp_dc_pct,
            r.idemp_ai_pct,
            r.peak_rss_mb,
            r.med_ms_per_mp,
            r.p95_ms_per_mp,
            r.dc_size_delta_pct,
        ));
    }

    md.push_str("\n## Table 2: Objective Forensic Prevalence\n\n");
    md.push_str("| Anomaly_Fact | File_Count | Prevalence_Pct | Max_Observed |\n");
    md.push_str("| :--- | ---: | ---: | :--- |\n");
    for r in &report.table2_forensics {
        md.push_str(&format!(
            "| {} | {} | {:.2}% | {} |\n",
            r.anomaly_fact, r.file_count, r.prevalence_pct, r.max_observed
        ));
    }

    md.push_str("\n## Table 3: Guard & Error Breakdown\n\n");
    md.push_str("| Reason_Code | Count | Sample_Paths |\n");
    md.push_str("| :--- | ---: | :--- |\n");
    if report.table3_errors.is_empty() {
        md.push_str("| (none) | 0 | - |\n");
    } else {
        for r in &report.table3_errors {
            md.push_str(&format!(
                "| {} | {} | {} |\n",
                r.reason_code,
                r.count,
                r.sample_paths.join(", ")
            ));
        }
    }

    md
}

/// Pure-Rust FIPS 180-4 SHA-256 returning lowercase 64-character hex digest.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *word = u32::from_be_bytes([
                chunk[off],
                chunk[off + 1],
                chunk[off + 2],
                chunk[off + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for word in h {
        for byte in word.to_be_bytes() {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

/// Pure-Rust RFC 4648 standard Base64 encoder.
fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((data.len() + 2) / 3) * 4);
    let mut i = 0usize;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | (data[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
        i += 3;
    }
    let rem = data.len() - i;
    if rem == 1 {
        let n = (data[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push('=');
    }
    out
}

#[derive(Debug, Clone, Serialize)]
struct GoldenRawMeta {
    width: u32,
    height: u32,
    stride: u32,
    channels: u8,
    alpha_mode: &'static str,
    color_space: &'static str,
    exif_applied: bool,
}

#[derive(Debug, Clone, Serialize)]
struct GoldenFixtureEntry {
    name: &'static str,
    input_b64: String,
    design_clean_sha256: String,
    ai_safe_export_sha256: String,
    clean_raw_dc_sha256: String,
    clean_raw_ai_sha256: String,
    raw_dc_meta: GoldenRawMeta,
    raw_ai_meta: GoldenRawMeta,
}

fn run_dump_golden() -> Result<(), String> {
    let limits = LimitsConfig::default();
    let ai_opts = AiSafeOptions::default();
    let raw_dc_opts = RawCleanOptions {
        mode: CleanMode::DesignClean,
        max_long_edge: None,
        background_rgb: [255, 255, 255],
    };
    let raw_ai_opts = RawCleanOptions {
        mode: CleanMode::AiSafeExport,
        max_long_edge: None,
        background_rgb: [255, 255, 255],
    };

    let fixtures: Vec<(&'static str, Vec<u8>)> = vec![
        ("png_trailing_bytes", synthetic::png_trailing_bytes()),
        ("png_plte_trns_hidden_rgb", synthetic::png_plte_trns_hidden_rgb()),
        ("png_rgb_trns_hidden_rgb", synthetic::png_rgb_trns_hidden_rgb()),
        ("png_gray_trns_hidden", synthetic::png_gray_trns_hidden()),
        ("png_16bit_rounding", synthetic::png_16bit_rounding()),
        ("png_benign_srgb_gama", synthetic::png_benign_srgb_gama()),
        ("png_exif_orientation_6", synthetic::png_exif_orientation_6()),
        ("png_with_valid_phys", synthetic::png_with_valid_phys()),
        ("png_non_srgb_icc", synthetic::png_non_srgb_icc()),
        ("png_apng_marker", synthetic::png_apng_marker()),
        (
            "jpeg_exif_orientation_6_with_thumb_eoi",
            synthetic::jpeg_exif_orientation_6_with_thumb_eoi(),
        ),
        ("jpeg_trailing_bytes", synthetic::jpeg_trailing_bytes()),
        ("jpeg_mpf_marker", synthetic::jpeg_mpf_marker()),
    ];

    let mut entries = Vec::with_capacity(fixtures.len());
    for (name, bytes) in fixtures {
        let dc = design_clean(&bytes, &limits)
            .map_err(|e| format!("design_clean failed on '{}': {}", name, e))?;
        let ai = ai_safe_export(&bytes, &limits, &ai_opts)
            .map_err(|e| format!("ai_safe_export failed on '{}': {}", name, e))?;
        let raw_dc = clean_raw_pixels(&bytes, &limits, &raw_dc_opts)
            .map_err(|e| format!("clean_raw_pixels(design_clean) failed on '{}': {}", name, e))?;
        let raw_ai = clean_raw_pixels(&bytes, &limits, &raw_ai_opts)
            .map_err(|e| format!("clean_raw_pixels(ai_safe_export) failed on '{}': {}", name, e))?;

        entries.push(GoldenFixtureEntry {
            name,
            input_b64: base64_encode(&bytes),
            design_clean_sha256: sha256_hex(&dc.png_bytes),
            ai_safe_export_sha256: sha256_hex(&ai.png_bytes),
            clean_raw_dc_sha256: sha256_hex(&raw_dc.pixels),
            clean_raw_ai_sha256: sha256_hex(&raw_ai.pixels),
            raw_dc_meta: GoldenRawMeta {
                width: raw_dc.width,
                height: raw_dc.height,
                stride: raw_dc.stride,
                channels: raw_dc.channels,
                alpha_mode: raw_dc.alpha_mode,
                color_space: raw_dc.color_space,
                exif_applied: raw_dc.exif_applied,
            },
            raw_ai_meta: GoldenRawMeta {
                width: raw_ai.width,
                height: raw_ai.height,
                stride: raw_ai.stride,
                channels: raw_ai.channels,
                alpha_mode: raw_ai.alpha_mode,
                color_space: raw_ai.color_space,
                exif_applied: raw_ai.exif_applied,
            },
        });
    }

    let json = serde_json::to_string_pretty(&entries)
        .map_err(|e| format!("failed to serialize golden fixtures: {}", e))?;
    println!("{}", json);
    Ok(())
}

fn main() {
    let mut cli = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {}", e);
            print_usage();
            std::process::exit(2);
        }
    };

    if cli.worker_mode {
        if let Err(e) = run_worker_mode() {
            eprintln!("worker error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    if cli.dump_golden {
        if let Err(e) = run_dump_golden() {
            eprintln!("dump-golden error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    if cli.include_synthetic {
        let synth_path = PathBuf::from(SYNTHETIC_DIR);
        if let Err(e) = materialize_synthetic_corpus(&synth_path) {
            eprintln!("failed to generate synthetic corpus: {}", e);
            std::process::exit(1);
        }
        cli.corpora
            .push((SYNTHETIC_CORPUS_NAME.to_string(), synth_path));
    }

    if cli.corpora.is_empty() {
        eprintln!("error: provide at least one --corpus <name>=<dir> or --include-synthetic");
        print_usage();
        std::process::exit(2);
    }

    // Collect jobs deterministically without following symlinks (.follow_links(false)).
    let mut corpus_order = Vec::new();
    let mut jobs = VecDeque::new();
    let mut initial_corpora = BTreeMap::new();

    for (name, dir) in &cli.corpora {
        if !initial_corpora.contains_key(name) {
            corpus_order.push(name.clone());
            initial_corpora.insert(name.clone(), CorpusAccumulator::default());
        }
        let mut paths = Vec::new();
        for entry in WalkDir::new(dir).follow_links(false).into_iter().flatten() {
            if entry.file_type().is_file() && is_candidate_image_file(entry.path()) {
                paths.push(entry.into_path());
            }
        }
        paths.sort();
        for path in paths {
            jobs.push_back(Job {
                corpus: name.clone(),
                path,
            });
        }
    }

    let total_files = jobs.len();
    eprintln!(
        "[Init] {} files discovered across {} corpora | Workers: {}",
        total_files,
        corpus_order.len(),
        cli.workers
    );

    let exe = match env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("failed to resolve current executable: {}", e);
            std::process::exit(1);
        }
    };

    let queue = Arc::new(Mutex::new(jobs));
    let shared = Arc::new(Mutex::new(SharedState {
        corpora: initial_corpora,
        forensics: ForensicSummaryAcc::default(),
        reasons: BTreeMap::new(),
        failures: Vec::new(),
        global_peak_rss_mb: 0.0,
        progress: ProgressState::new(total_files),
    }));

    let timeout = Duration::from_secs(cli.timeout_secs);
    let mut handles = Vec::with_capacity(cli.workers);

    for _ in 0..cli.workers {
        let queue_ref = Arc::clone(&queue);
        let shared_ref = Arc::clone(&shared);
        let exe_ref = exe.clone();

        handles.push(thread::spawn(move || {
            let mut worker: Option<ManagedWorker> = None;

            loop {
                let job = {
                    let mut q = queue_ref.lock().unwrap();
                    q.pop_front()
                };
                let job = match job {
                    Some(j) => j,
                    None => break,
                };

                if worker.is_none() {
                    match ManagedWorker::spawn(&exe_ref) {
                        Ok(w) => worker = Some(w),
                        Err(e) => {
                            let mut st = shared_ref.lock().unwrap();
                            let acc = st.corpora.entry(job.corpus.clone()).or_default();
                            acc.files += 1;
                            acc.panics_crashes += 1;
                            let path_s = job.path.display().to_string();
                            record_reason(&mut st.reasons, "WORKER_SPAWN_ERR", &path_s);
                            st.progress
                                .record_and_maybe_print(&job.corpus, ProgressKind::Crash);
                            st.failures.push(FailureRecord {
                                corpus: job.corpus,
                                path: path_s,
                                reason: "SpawnError".to_string(),
                                detail: e.to_string(),
                            });
                            continue;
                        }
                    }
                }

                let path_s = job.path.display().to_string();
                let req_line = match serde_json::to_string(&WorkerRequest {
                    path: path_s.clone(),
                }) {
                    Ok(s) => s,
                    Err(e) => {
                        let mut st = shared_ref.lock().unwrap();
                        let acc = st.corpora.entry(job.corpus.clone()).or_default();
                        acc.files += 1;
                        acc.panics_crashes += 1;
                        record_reason(&mut st.reasons, "IPC_ENCODE_ERR", &path_s);
                        st.progress
                            .record_and_maybe_print(&job.corpus, ProgressKind::Crash);
                        st.failures.push(FailureRecord {
                            corpus: job.corpus,
                            path: path_s,
                            reason: "Crash".to_string(),
                            detail: e.to_string(),
                        });
                        continue;
                    }
                };

                let mut active = worker.take().unwrap();
                let send_ok = active
                    .stdin
                    .write_all(req_line.as_bytes())
                    .and_then(|_| active.stdin.write_all(b"\n"))
                    .and_then(|_| active.stdin.flush())
                    .is_ok();

                if !send_ok {
                    let status = active.kill_and_reap();
                    let (reason, detail) = match status {
                        Some(s) => classify_crash_status(s),
                        None => ("Crash", "broken pipe to worker".to_string()),
                    };
                    let mut st = shared_ref.lock().unwrap();
                    let acc = st.corpora.entry(job.corpus.clone()).or_default();
                    acc.files += 1;
                    acc.panics_crashes += 1;
                    record_reason(&mut st.reasons, reason, &path_s);
                    st.progress
                        .record_and_maybe_print(&job.corpus, ProgressKind::Crash);
                    st.failures.push(FailureRecord {
                        corpus: job.corpus,
                        path: path_s,
                        reason: reason.to_string(),
                        detail,
                    });
                    continue;
                }

                match active.rx.recv_timeout(timeout) {
                    Ok(Some(line)) => {
                        let proc_rss = read_proc_vm_hwm_mb(active.pid());
                        match serde_json::from_str::<WorkerResponse>(&line) {
                            Ok(resp) => {
                                let rss = resp.worker_peak_rss_mb.max(proc_rss);
                                let should_respawn = resp.outcome == FileOutcome::Panic;

                                {
                                    let mut st = shared_ref.lock().unwrap();
                                    if rss > st.global_peak_rss_mb {
                                        st.global_peak_rss_mb = rss;
                                    }
                                    if let Some(ref facts) = resp.facts {
                                        record_facts(&mut st.forensics, facts);
                                    }
                                    let acc = st.corpora.entry(job.corpus.clone()).or_default();
                                    acc.files += 1;
                                    if rss > acc.peak_rss_mb {
                                        acc.peak_rss_mb = rss;
                                    }

                                    let progress_kind = match resp.outcome {
                                        FileOutcome::CleanedOk => {
                                            acc.cleaned_ok += 1;
                                            if resp.dc_idempotent {
                                                acc.dc_idem_pass += 1;
                                            }
                                            if resp.ai_idempotent {
                                                acc.ai_idem_pass += 1;
                                            }
                                            if let Some(ms) = resp.ms_per_mp {
                                                acc.ms_per_mp_samples.push(ms);
                                            }
                                            acc.orig_bytes_cleaned += resp.orig_bytes as u64;
                                            acc.dc_bytes_cleaned += resp.dc_out_bytes as u64;
                                            ProgressKind::Ok
                                        }
                                        FileOutcome::RejectedGuard => {
                                            acc.rejected_guard += 1;
                                            let code = resp
                                                .reason_code
                                                .as_deref()
                                                .unwrap_or("GUARD_REJECT");
                                            record_reason(&mut st.reasons, code, &path_s);
                                            ProgressKind::Guard
                                        }
                                        FileOutcome::DecodeErr => {
                                            acc.decode_err += 1;
                                            let code = resp
                                                .reason_code
                                                .as_deref()
                                                .unwrap_or("DECODE_ERROR");
                                            record_reason(&mut st.reasons, code, &path_s);
                                            ProgressKind::Err
                                        }
                                        FileOutcome::Panic => {
                                            acc.panics_crashes += 1;
                                            record_reason(&mut st.reasons, "Panic", &path_s);
                                            st.failures.push(FailureRecord {
                                                corpus: job.corpus.clone(),
                                                path: path_s.clone(),
                                                reason: "Panic".to_string(),
                                                detail: resp
                                                    .error_detail
                                                    .unwrap_or_else(|| "panic".to_string()),
                                            });
                                            ProgressKind::Crash
                                        }
                                    };
                                    for idemp_fail in resp.idemp_failures {
                                        st.failures.push(FailureRecord {
                                            corpus: job.corpus.clone(),
                                            path: path_s.clone(),
                                            reason: idemp_fail.reason,
                                            detail: idemp_fail.detail,
                                        });
                                    }
                                    st.progress
                                        .record_and_maybe_print(&job.corpus, progress_kind);
                                }

                                if should_respawn {
                                    active.shutdown();
                                } else {
                                    worker = Some(active);
                                }
                            }
                            Err(e) => {
                                active.kill_and_reap();
                                let mut st = shared_ref.lock().unwrap();
                                let acc = st.corpora.entry(job.corpus.clone()).or_default();
                                acc.files += 1;
                                acc.panics_crashes += 1;
                                record_reason(&mut st.reasons, "IPC_DECODE_CRASH", &path_s);
                                st.progress
                                    .record_and_maybe_print(&job.corpus, ProgressKind::Crash);
                                st.failures.push(FailureRecord {
                                    corpus: job.corpus,
                                    path: path_s,
                                    reason: "Crash".to_string(),
                                    detail: format!("malformed worker JSON: {}", e),
                                });
                            }
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let proc_rss = read_proc_vm_hwm_mb(active.pid());
                        let _ = active.kill_and_reap();
                        let mut st = shared_ref.lock().unwrap();
                        if proc_rss > st.global_peak_rss_mb {
                            st.global_peak_rss_mb = proc_rss;
                        }
                        let acc = st.corpora.entry(job.corpus.clone()).or_default();
                        acc.files += 1;
                        acc.panics_crashes += 1;
                        if proc_rss > acc.peak_rss_mb {
                            acc.peak_rss_mb = proc_rss;
                        }
                        record_reason(&mut st.reasons, "Timeout", &path_s);
                        st.progress
                            .record_and_maybe_print(&job.corpus, ProgressKind::Crash);
                        st.failures.push(FailureRecord {
                            corpus: job.corpus,
                            path: path_s,
                            reason: "Timeout".to_string(),
                            detail: format!("exceeded {}s per-file timeout", timeout.as_secs()),
                        });
                    }
                    Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                        let status = active.child.wait().ok();
                        let (reason, detail) = match status {
                            Some(s) => classify_crash_status(s),
                            None => ("OomKill", "worker closed stdout unexpectedly".to_string()),
                        };
                        let mut st = shared_ref.lock().unwrap();
                        let acc = st.corpora.entry(job.corpus.clone()).or_default();
                        acc.files += 1;
                        acc.panics_crashes += 1;
                        record_reason(&mut st.reasons, reason, &path_s);
                        st.progress
                            .record_and_maybe_print(&job.corpus, ProgressKind::Crash);
                        st.failures.push(FailureRecord {
                            corpus: job.corpus,
                            path: path_s,
                            reason: reason.to_string(),
                            detail,
                        });
                    }
                }
            }

            if let Some(w) = worker {
                w.shutdown();
            }
        }));
    }

    for h in handles {
        let _ = h.join();
    }

    let rusage_rss_mb = getrusage_children_maxrss_mb();
    let mut st = shared.lock().unwrap();
    st.progress.print_final_if_needed();
    let global_peak_rss_mb = st.global_peak_rss_mb.max(rusage_rss_mb);

    // Build Table 1 rows (one per corpus + TOTAL).
    let mut table1 = Vec::new();
    let mut total_acc = CorpusAccumulator::default();
    for name in &corpus_order {
        if let Some(acc) = st.corpora.get(name) {
            let mut row = build_table1_row(name.clone(), acc);
            if row.peak_rss_mb == 0.0 && acc.files > 0 {
                row.peak_rss_mb = global_peak_rss_mb;
            }
            table1.push(row);

            total_acc.files += acc.files;
            total_acc.cleaned_ok += acc.cleaned_ok;
            total_acc.rejected_guard += acc.rejected_guard;
            total_acc.decode_err += acc.decode_err;
            total_acc.panics_crashes += acc.panics_crashes;
            total_acc.dc_idem_pass += acc.dc_idem_pass;
            total_acc.ai_idem_pass += acc.ai_idem_pass;
            total_acc.peak_rss_mb = total_acc.peak_rss_mb.max(acc.peak_rss_mb);
            total_acc
                .ms_per_mp_samples
                .extend_from_slice(&acc.ms_per_mp_samples);
            total_acc.orig_bytes_cleaned += acc.orig_bytes_cleaned;
            total_acc.dc_bytes_cleaned += acc.dc_bytes_cleaned;
        }
    }
    total_acc.peak_rss_mb = total_acc.peak_rss_mb.max(global_peak_rss_mb);
    table1.push(build_table1_row("TOTAL".to_string(), &total_acc));

    let table2 = build_table2(&st.forensics);

    let mut table3: Vec<Table3Row> = st
        .reasons
        .iter()
        .map(|(code, b)| Table3Row {
            reason_code: code.clone(),
            count: b.count,
            sample_paths: b.samples.clone(),
        })
        .collect();
    table3.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.reason_code.cmp(&b.reason_code))
    });

    let report = AuditReport {
        workers: cli.workers,
        timeout_secs: cli.timeout_secs,
        global_peak_rss_mb,
        inspected_files: st.forensics.inspected_files,
        table1_health: table1,
        table2_forensics: table2,
        table3_errors: table3,
    };

    let markdown = render_markdown(&report);

    if let Err(e) = fs::create_dir_all(&cli.out_dir) {
        eprintln!("failed to create out-dir {}: {}", cli.out_dir.display(), e);
        std::process::exit(1);
    }

    // Write report.json
    let json_path = cli.out_dir.join("report.json");
    if let Err(e) = serde_json::to_string_pretty(&report)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
        .and_then(|s| fs::write(&json_path, s))
    {
        eprintln!("failed to write {}: {}", json_path.display(), e);
        std::process::exit(1);
    }

    // Write report.md
    let md_path = cli.out_dir.join("report.md");
    if let Err(e) = fs::write(&md_path, &markdown) {
        eprintln!("failed to write {}: {}", md_path.display(), e);
        std::process::exit(1);
    }

    // Write failures.jsonl
    let fail_path = cli.out_dir.join("failures.jsonl");
    match File::create(&fail_path) {
        Ok(file) => {
            let mut w = BufWriter::new(file);
            for rec in &st.failures {
                if let Ok(line) = serde_json::to_string(rec) {
                    let _ = writeln!(w, "{}", line);
                }
            }
            let _ = w.flush();
        }
        Err(e) => {
            eprintln!("failed to write {}: {}", fail_path.display(), e);
            std::process::exit(1);
        }
    }

    // Print Tables 1-3 directly to terminal stdout.
    print!("{}", markdown);
}

#[cfg(test)]
mod tests {
    use super::{base64_encode, sha256_hex};

    #[test]
    fn test_sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn test_base64_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
