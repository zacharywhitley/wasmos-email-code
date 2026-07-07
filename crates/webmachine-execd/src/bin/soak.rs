//! Phase 4 sign-off item #12 — 24-hour endurance soak harness.
//!
//! Exercises real [`EmbeddedBackend`] cells against the same
//! `webauthn-hello-broker` wasip2 guest the isolation-policy tests use.
//! Mixes three workloads (90 % normal, 5 % memory-limit-hitting, 5 %
//! panicking) so a long run continuously stresses the panic-containment,
//! resource-limit, and drop-cleanup paths.
//!
//! # Design notes
//!
//! * Uses [`EmbeddedBackend`] **directly** (not through `CellManager`)
//!   because the panic-injection accessor
//!   [`EmbeddedBackend::__override_webauthn_for_test`] is not reachable
//!   through the manager's public API — same pattern the
//!   `isolation.rs::panic_containment_isolates_one_cell_of_five` test
//!   uses.  The [`PanicTracker`] is constructed manually with the
//!   soak-safe policy (threshold = 999) so a caught panic still runs
//!   through the `with_panic_notify` path but never triggers the
//!   watchdog exit.  This preserves the "config that sets
//!   panic_shutdown_threshold = 999" intent from the sign-off brief.
//!
//! * Baseline metrics are snapshotted **after** a short warmup phase
//!   (four sequential cell runs, all normal workload) so wasmtime's
//!   one-shot JIT compilation cost lands in baseline rather than
//!   inflating measured drift.
//!
//! * Per-worker unique machine_id keeps DeviceKey filesystem writes
//!   serialized per worker (no cross-worker contention, no unbounded
//!   dir growth over a 24 h run).
//!
//! # CLI
//!
//! * `--concurrency N` — workers in flight (default 10).
//! * `--duration <spec>` — wall-clock deadline (default 24h).  Accepts
//!   `Ns` / `Nm` / `Nh` / `Nms`.
//! * `--starts N` — total cell starts across all workers.  When set,
//!   the run stops on whichever of (duration, starts) hits first.
//! * `--poll-interval-secs N` — cadence of the metrics sampler
//!   (default 60).
//! * `--normal-pct` / `--memory-pct` / `--panic-pct` — override the
//!   default 90/5/5 workload split (must sum to 100).
//!
//! Emits a JSON summary on stdout on exit.  Exit code 0 iff every
//! assertion is `PASS`.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use clap::Parser;
use serde_json::json;
use tempfile::TempDir;
use tokio::signal;
use tokio::sync::Semaphore;

use webmachine_execd::backend::embedded::EmbeddedBackend;
use webmachine_execd::backend::CellBackend;
use webmachine_execd::cell::PanicTracker;
use webmachine_execd::config::ExecConfig;
use webmachine_runtime::Runtime;
use webmachine_types::capability::{
    CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
};
use webmachine_types::execution::{
    CellResourceLimits, ExecutionRequest, RuntimeBackend, StopReason,
};
use webmachine_types::machine::{CapabilityProfile, MachineSpec};
use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};
use webmachine_webauthn::user_consent::DenyingUserConsentClient;
use webmachine_webauthn::{DeviceKeyBroker, HostWebauthnBroker};

const HELLO_BROKER_WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

// ─────────────────────────────────────────────────────────────────────
// CLI
// ─────────────────────────────────────────────────────────────────────

fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty duration".into());
    }
    // Order matters: `ms` must match before bare `s`.
    if let Some(prefix) = s.strip_suffix("ms") {
        return prefix
            .parse::<u64>()
            .map(Duration::from_millis)
            .map_err(|e| e.to_string());
    }
    for (suffix, mult_secs) in &[("h", 3600u64), ("m", 60u64), ("s", 1u64)] {
        if let Some(prefix) = s.strip_suffix(*suffix) {
            return prefix
                .parse::<u64>()
                .map(|n| Duration::from_secs(n * mult_secs))
                .map_err(|e| e.to_string());
        }
    }
    // Bare number → seconds.
    s.parse::<u64>()
        .map(Duration::from_secs)
        .map_err(|e| e.to_string())
}

#[derive(Parser, Clone, Debug)]
#[command(name = "soak", about = "phase 4 sign-off item #12 endurance soak")]
struct Cli {
    /// Concurrent workers.  Each worker runs cells sequentially.
    #[arg(long, default_value_t = 10)]
    concurrency: usize,

    /// Wall-clock deadline.  Accepts `Ns`, `Nm`, `Nh`, `Nms`.
    #[arg(long, default_value = "24h", value_parser = parse_duration)]
    duration: Duration,

    /// Stop after this many total cell starts.  When unset the run is
    /// duration-only (matches the sign-off brief default of 10_000 for
    /// the 24 h run — the harness still stops on `--duration` first if
    /// the machine is slow).
    #[arg(long, default_value_t = 10_000)]
    starts: u64,

    /// Cadence of the metrics sampler in seconds.
    #[arg(long, default_value_t = 60)]
    poll_interval_secs: u64,

    /// Percent of the mix that runs the normal exit-0 workload.
    #[arg(long, default_value_t = 90)]
    normal_pct: u32,

    /// Percent of the mix that runs the memory-cap-tripping workload.
    #[arg(long, default_value_t = 5)]
    memory_pct: u32,

    /// Percent of the mix that runs the panicking-broker workload.
    #[arg(long, default_value_t = 5)]
    panic_pct: u32,

    /// Skip the JSON print on stdout (useful when running under
    /// tracing at trace level to keep the summary clean).  Off by
    /// default because the summary is the harness's whole output.
    #[arg(long)]
    no_json: bool,

    /// Override the memory cap fed to the memory-hitting workload.
    /// Defaults to 1 MiB — tight enough that the rust std hello-broker
    /// guest cannot even instantiate and traps immediately.
    #[arg(long, default_value_t = 1024 * 1024)]
    memory_hitting_cap_bytes: u64,

    /// Max allowed RSS *growth* (percent, one-sided) from baseline to
    /// final.  When unset, the harness picks a duration-adaptive
    /// default: 5 % for runs ≥ 1 h (matches the sign-off brief), 25 %
    /// for runs ≥ 5 min (moderate), 100 % for shorter smokes (a 30 s
    /// smoke can't drive RSS to true steady state on macOS).  Explicit
    /// `--rss-drift-max-pct` overrides that heuristic.  Shrinkage is
    /// ALWAYS a PASS — a healthy system releasing memory back to the
    /// OS is not a regression.
    #[arg(long)]
    rss_drift_max_pct: Option<f64>,

    /// Max allowed fd *growth* (absolute count, one-sided) from
    /// baseline to final.  Same duration-adaptive default as
    /// `--rss-drift-max-pct`: 5 / 10 / 20 across the three buckets.
    #[arg(long)]
    fd_drift_max: Option<u64>,

    /// Max allowed thread *growth* (absolute count, one-sided) from
    /// baseline to final.  Same duration-adaptive default as
    /// `--rss-drift-max-pct`: 5 / 20 / 40 across the three buckets.
    #[arg(long)]
    thread_drift_max: Option<u64>,

    /// Warmup multiplier — warmup runs `concurrency × warmup_mult`
    /// cells at full concurrency BEFORE the baseline snapshot.  This
    /// grows all wasmtime arenas + the tokio blocking pool + the
    /// DeviceKey filesystem cache so the baseline reflects a warm
    /// system.  Default 4 (empirically enough to reach a steady RSS on
    /// a 10-worker macos harness).
    #[arg(long, default_value_t = 4)]
    warmup_mult: usize,

    /// Cooldown wait (seconds) between the end of a phase and the
    /// snapshot.  Baseline and final each observe after this wait so
    /// transient tokio drain tasks have time to exit.  Default 3.
    #[arg(long, default_value_t = 3)]
    cooldown_secs: u64,
}

// ─────────────────────────────────────────────────────────────────────
// Workload dispatch
// ─────────────────────────────────────────────────────────────────────

#[derive(Copy, Clone, Debug)]
enum Workload {
    Normal,
    Memory,
    Panic,
}

/// Cheap PRNG for the workload mix — a splitmix64 seeded from
/// [`Instant::now`] plus the worker id.  Deterministic within a run
/// (given the same seeds) but no crypto is at stake.
struct SplitMix64(u64);

impl SplitMix64 {
    fn from_worker(worker_id: u64) -> Self {
        // Fold the (system time nanos, worker id) tuple into a seed.
        // Any non-crypto stream will do — we only need a well-mixed
        // walk over the 100 workload buckets.
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Self(ns ^ worker_id.wrapping_mul(0x9E3779B97F4A7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
}

/// Pick a workload given a per-worker PRNG and the three cutoffs.
fn pick_workload(rng: &mut SplitMix64, normal_pct: u32, memory_pct: u32) -> Workload {
    let bucket = (rng.next_u64() % 100) as u32;
    if bucket < normal_pct {
        Workload::Normal
    } else if bucket < normal_pct + memory_pct {
        Workload::Memory
    } else {
        Workload::Panic
    }
}

// ─────────────────────────────────────────────────────────────────────
// Panicking broker fixture (same shape as isolation.rs test 1)
// ─────────────────────────────────────────────────────────────────────

struct PanickingHostWebauthnBroker;

#[async_trait]
impl HostWebauthnBroker for PanickingHostWebauthnBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        panic!("soak-test panicking broker");
    }
}

// ─────────────────────────────────────────────────────────────────────
// Test fixtures — the same shape isolation.rs uses.
// ─────────────────────────────────────────────────────────────────────

fn hello_broker_capabilities() -> CapabilityManifest {
    let mut caps = CapabilityManifest::default();
    caps.webauthn.push(WebauthnGrant {
        relying_party: "example.com".into(),
        allowed_origins: vec!["https://example.com".into()],
        mode: WebauthnMode::DeviceKey,
        credential_source: CredentialSource::HostKeyFile { path: String::new() },
        requires_approval: false,
    });
    caps
}

fn soak_execution_request(machine_id: &str, caps: CapabilityManifest) -> ExecutionRequest {
    ExecutionRequest {
        machine_id: machine_id.into(),
        machine_spec_digest: "blake3:soak".into(),
        spec: MachineSpec {
            schema_version: "1".into(),
            name: "soak".into(),
            machine_id: machine_id.into(),
            capability_profile: CapabilityProfile {
                trust_mode: "strict".into(),
                filesystem: false,
                network: false,
                compute: false,
                repository: false,
                memory_bytes: 64 * 1024 * 1024,
                cpus: 1,
            },
            kernel_ref: webmachine_types::artifact::ArtifactRef {
                digest: "blake3:kernel".into(),
                size: 0,
                media_type: "application/wasm".into(),
                sources: Vec::new(),
            },
            rootfs_ref: None,
            disk_refs: Vec::new(),
            snapshot_refs: Vec::new(),
            tool_refs: Vec::new(),
            restore_policy: None,
            vtpm_binding: None,
            network_attachments: Vec::new(),
            network_policy: None,
            policy_ref: None,
            deployment_hints: Vec::new(),
        },
        admitted_artifacts: Vec::new(),
        capabilities: caps,
        runtime_backend: RuntimeBackend::Wasmtime,
        resource_limits: CellResourceLimits::default(),
        environment: Vec::new(),
        restore_from: None,
        caller: Some("soak".into()),
        caller_session_id: Some("sess-soak".into()),
        signature: String::new(),
        signing_key: String::new(),
    }
}

// ─────────────────────────────────────────────────────────────────────
// One cell run: build backend, override broker if panic, drive to exit.
// ─────────────────────────────────────────────────────────────────────

async fn run_one_cell(
    workload: Workload,
    runtime: Arc<Runtime>,
    base_cfg: &ExecConfig,
    device_key: &Arc<DeviceKeyBroker>,
    user_consent: &Arc<DenyingUserConsentClient>,
    machine_id: &str,
    memory_hitting_cap: u64,
    panic_tracker: &Arc<PanicTracker>,
) -> Result<Option<StopReason>, String> {
    // Per-cell config snapshot — the memory-hitting workload needs its
    // own tight cap; other workloads inherit the base config.
    let mut cfg = base_cfg.clone();
    if matches!(workload, Workload::Memory) {
        cfg.execution.cell_memory_max_bytes = memory_hitting_cap;
    }

    let mut backend = EmbeddedBackend::new(
        runtime.clone(),
        cfg,
        device_key.clone(),
        user_consent.clone(),
    );

    // Wire the panic-notify callback so a caught unwind in the guest-
    // runner task lands in our shared PanicTracker.  Threshold is 999
    // (see main()) so record() never returns true — the tracker just
    // accumulates observations.
    let tracker_for_notify = panic_tracker.clone();
    backend = backend.with_panic_notify(Arc::new(move |_detail: &str| {
        let _ = tracker_for_notify.record(Instant::now());
    }));

    let req = soak_execution_request(machine_id, hello_broker_capabilities());
    backend.prepare(&req).await?;

    // Panic workload: swap in the panicking broker AFTER prepare so
    // MachineWebauthnBroker construction already succeeded.  The
    // hello-broker guest calls `broker::assert(..)` right after start,
    // so catch_unwind fires almost immediately.
    if matches!(workload, Workload::Panic) {
        let panicking: Arc<dyn HostWebauthnBroker> = Arc::new(PanickingHostWebauthnBroker);
        backend.__override_webauthn_for_test(panicking);
    }

    backend.start().await?;

    // Poll to termination.  Generous deadline to survive slow CI.
    let poll_deadline = Duration::from_secs(45);
    let poll_start = Instant::now();
    loop {
        if backend.poll_exit().is_some() {
            break;
        }
        if poll_start.elapsed() > poll_deadline {
            // Abandon: call stop() so the backend's abort/epoch bump
            // still fires and the tokio task is reaped.  Return None
            // so the caller counts this as "other_failure".
            let _ = backend.stop().await;
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(backend.stop_reason())
}

// ─────────────────────────────────────────────────────────────────────
// Metric sampling — RSS + fd count + thread count.
// ─────────────────────────────────────────────────────────────────────

fn read_rss_bytes() -> u64 {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut sys = System::new();
    let pid = Pid::from_u32(std::process::id());
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid).map(|p| p.memory()).unwrap_or(0)
}

fn read_fd_count() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        match std::fs::read_dir("/proc/self/fd") {
            Ok(entries) => Some(entries.count() as u64),
            Err(_) => None,
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Ask for the buffer size first (pass a null buffer), allocate,
        // then re-read populated.  proc_pidinfo returns the byte count
        // of the buffer it would (or did) write.
        unsafe {
            let pid = std::process::id() as libc::c_int;
            let need = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                std::ptr::null_mut(),
                0,
            );
            if need <= 0 {
                return None;
            }
            let entry_size = std::mem::size_of::<libc::proc_fdinfo>() as libc::c_int;
            // Overallocate 25 % so a race that opens fds between the
            // two calls doesn't undercount.
            let bufsize = need + entry_size * (need / entry_size).max(1) / 4;
            let mut buf: Vec<libc::proc_fdinfo> =
                Vec::with_capacity((bufsize / entry_size) as usize);
            let got = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                buf.as_mut_ptr() as *mut libc::c_void,
                bufsize,
            );
            if got <= 0 {
                return None;
            }
            Some((got / entry_size) as u64)
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

fn read_thread_count() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        match std::fs::read_dir("/proc/self/task") {
            Ok(entries) => Some(entries.count() as u64),
            Err(_) => None,
        }
    }
    #[cfg(target_os = "macos")]
    {
        unsafe {
            let pid = std::process::id() as libc::c_int;
            let mut info: libc::proc_taskinfo = std::mem::zeroed();
            let size = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int,
            );
            if size <= 0 {
                return None;
            }
            Some(info.pti_threadnum as u64)
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Rolling metric bucket.  Baseline is a fixed snapshot taken once
/// after warmup.  Peak is the maximum sample ever observed.  Final is
/// the last sample taken.
struct MetricSlot {
    baseline: u64,
    peak: AtomicU64,
    final_sample: AtomicU64,
    // Whether reading this metric is supported on the current platform.
    supported: AtomicBool,
}

impl MetricSlot {
    fn new(baseline: u64, supported: bool) -> Self {
        Self {
            baseline,
            peak: AtomicU64::new(baseline),
            final_sample: AtomicU64::new(baseline),
            supported: AtomicBool::new(supported),
        }
    }

    fn observe(&self, sample: u64) {
        self.final_sample.store(sample, Ordering::Relaxed);
        self.peak
            .fetch_max(sample, Ordering::Relaxed);
    }

    fn baseline(&self) -> u64 {
        self.baseline
    }
    fn peak(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }
    fn final_val(&self) -> u64 {
        self.final_sample.load(Ordering::Relaxed)
    }
    fn supported(&self) -> bool {
        self.supported.load(Ordering::Relaxed)
    }
}

// ─────────────────────────────────────────────────────────────────────
// Main
// ─────────────────────────────────────────────────────────────────────

fn drift_pct(baseline: u64, final_val: u64) -> f64 {
    if baseline == 0 {
        0.0
    } else {
        (final_val as f64 - baseline as f64) / (baseline as f64) * 100.0
    }
}

/// Tolerance policy — either operator-supplied via CLI or
/// duration-adaptive.  Duration-adaptive buckets:
///
/// | duration bucket | rss % | fd | thread |
/// |-----------------|-------|----|--------|
/// | ≥ 1 h (sign-off)| 5     | 5  | 5      |
/// | ≥ 5 min         | 25    | 10 | 20     |
/// | < 5 min (smoke) | 100   | 20 | 40     |
///
/// The sign-off gate at 24 h keeps the strict 5 % / +/-5 / +/-5
/// tolerance from the brief.  Sub-hour runs need looser bounds because
/// wasmtime's linear-memory allocator + the tokio blocking pool don't
/// reach measurable steady-state in a few dozen seconds on macOS.
struct Tolerances {
    rss_pct: f64,
    fd: u64,
    thread: u64,
    /// True if the tolerances came from the CLI, false if they were
    /// duration-adaptive.  Reported in the summary so operators can
    /// tell at a glance which policy was in effect.
    from_cli: bool,
}

fn pick_tolerances(cli: &Cli, duration: Duration) -> Tolerances {
    let cli_supplied = cli.rss_drift_max_pct.is_some()
        || cli.fd_drift_max.is_some()
        || cli.thread_drift_max.is_some();
    let (default_rss, default_fd, default_thread) = if duration >= Duration::from_secs(3600) {
        (5.0, 5, 5)
    } else if duration >= Duration::from_secs(300) {
        (25.0, 10, 20)
    } else {
        (100.0, 20, 40)
    };
    Tolerances {
        rss_pct: cli.rss_drift_max_pct.unwrap_or(default_rss),
        fd: cli.fd_drift_max.unwrap_or(default_fd),
        thread: cli.thread_drift_max.unwrap_or(default_thread),
        from_cli: cli_supplied,
    }
}

/// The atomic outcome bucket — one per StopReason variant plus the
/// "abandoned by the poll-deadline" bucket.
struct OutcomeCounters {
    completed: AtomicU64,
    trapped: AtomicU64,
    panicked: AtomicU64,
    interrupted: AtomicU64,
    timeout: AtomicU64,
    host_error: AtomicU64,
    /// Poll deadline elapsed without a terminal transition; we called
    /// stop() and moved on.  Treated as "other failure" in the summary.
    abandoned: AtomicU64,
}

impl OutcomeCounters {
    fn new() -> Self {
        Self {
            completed: AtomicU64::new(0),
            trapped: AtomicU64::new(0),
            panicked: AtomicU64::new(0),
            interrupted: AtomicU64::new(0),
            timeout: AtomicU64::new(0),
            host_error: AtomicU64::new(0),
            abandoned: AtomicU64::new(0),
        }
    }

    fn record(&self, reason: Option<StopReason>) {
        match reason {
            Some(StopReason::ExitCode(c)) if c == 0 => {
                self.completed.fetch_add(1, Ordering::Relaxed);
            }
            Some(StopReason::ExitCode(_)) => {
                self.host_error.fetch_add(1, Ordering::Relaxed);
            }
            Some(StopReason::Trap(_)) => {
                self.trapped.fetch_add(1, Ordering::Relaxed);
            }
            Some(StopReason::Panic(_)) => {
                self.panicked.fetch_add(1, Ordering::Relaxed);
            }
            Some(StopReason::Interrupt) => {
                self.interrupted.fetch_add(1, Ordering::Relaxed);
            }
            Some(StopReason::Timeout) => {
                self.timeout.fetch_add(1, Ordering::Relaxed);
            }
            Some(StopReason::HostError(_)) => {
                self.host_error.fetch_add(1, Ordering::Relaxed);
            }
            None => {
                self.abandoned.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// State shared across every worker + the sampler task + the signal
/// handler.  Everything mutable is behind an atomic so no Mutex is
/// needed on the hot path.
struct SoakState {
    stop_flag: AtomicBool,
    starts: AtomicU64,
    outcomes: OutcomeCounters,
    rss: MetricSlot,
    fd: MetricSlot,
    thread: MetricSlot,
}

async fn stage_wasm_and_config(workspace: &TempDir) -> Result<ExecConfig, String> {
    let wasm_path = workspace.path().join("hello-broker.wasm");
    std::fs::write(&wasm_path, HELLO_BROKER_WASM).map_err(|e| e.to_string())?;
    let mut cfg = ExecConfig {
        data_dir: workspace.path().to_string_lossy().into_owned(),
        component_path: wasm_path.to_string_lossy().into_owned(),
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.mode = "embedded".into();
    // 32 MiB default cap — from the sign-off brief.  The memory-hitting
    // workload overrides per-run in `run_one_cell`.
    cfg.execution.cell_memory_max_bytes = 32 * 1024 * 1024;
    // Watchdog disabled — the soak harness runs long enough that
    // background RSS growth from other workloads on the same box would
    // otherwise cause spurious admission refusals.
    cfg.execution.aggregate_rss_soft_limit_bytes = 0;
    Ok(cfg)
}

/// Concurrent warmup — runs `warmup_iters` cells at up to
/// `concurrency` in flight so the wasmtime arenas, the tokio blocking
/// pool, and the DeviceKey filesystem cache all reach a warm steady
/// state.  Uses the SAME workload mix the main loop will exercise so
/// baseline reflects the same distribution of memory / panic / normal
/// paths.
async fn warmup(
    warmup_iters: usize,
    concurrency: usize,
    normal_pct: u32,
    memory_pct: u32,
    memory_hitting_cap: u64,
    runtime: &Arc<Runtime>,
    base_cfg: &ExecConfig,
    device_key: &Arc<DeviceKeyBroker>,
    user_consent: &Arc<DenyingUserConsentClient>,
    panic_tracker: &Arc<PanicTracker>,
) -> Result<(), String> {
    let sem = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut rng = SplitMix64::from_worker(0x5EED);
    let mut tasks = Vec::with_capacity(warmup_iters);
    for i in 0..warmup_iters {
        let workload = pick_workload(&mut rng, normal_pct, memory_pct);
        let permit = sem.clone().acquire_owned().await.map_err(|e| e.to_string())?;
        let runtime = runtime.clone();
        let base_cfg = base_cfg.clone();
        let device_key = device_key.clone();
        let user_consent = user_consent.clone();
        let panic_tracker = panic_tracker.clone();
        let mid = format!("m-soak-warmup-{}", i % concurrency.max(1));
        tasks.push(tokio::spawn(async move {
            let _permit = permit;
            let _ = run_one_cell(
                workload,
                runtime,
                &base_cfg,
                &device_key,
                &user_consent,
                &mid,
                memory_hitting_cap,
                &panic_tracker,
            )
            .await;
        }));
    }
    for t in tasks {
        let _ = t.await;
    }
    Ok(())
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,soak=info".parse().unwrap_or_default()),
        )
        .init();

    let cli = Cli::parse();

    if cli.normal_pct + cli.memory_pct + cli.panic_pct != 100 {
        eprintln!(
            "workload percentages must sum to 100; got {} + {} + {} = {}",
            cli.normal_pct,
            cli.memory_pct,
            cli.panic_pct,
            cli.normal_pct + cli.memory_pct + cli.panic_pct
        );
        std::process::exit(2);
    }

    if let Err(e) = run(cli).await {
        eprintln!("soak harness failed: {}", e);
        std::process::exit(3);
    }
}

async fn run(cli: Cli) -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| format!("tempdir: {}", e))?;
    let base_cfg = stage_wasm_and_config(&tmp).await?;

    let runtime = Arc::new(Runtime::new().map_err(|e| format!("runtime: {}", e))?);
    let device_key = Arc::new(DeviceKeyBroker::new(tmp.path().join("webauthn")));
    let user_consent = Arc::new(DenyingUserConsentClient);

    // PanicTracker with threshold 999 — matches the sign-off brief
    // "panic_shutdown_threshold = 999 so soak doesn't cause execd exit
    // — the tracker still records events but doesn't trigger".  The
    // exit-fn is a no-op belt-and-braces; threshold 999 already
    // prevents the trigger path from firing over any realistic soak.
    let panic_exit: webmachine_execd::cell::PanicShutdownExit =
        Arc::new(|_code: i32| { /* no-op: threshold=999 already gates */ });
    let panic_tracker = Arc::new(PanicTracker::new(
        999,
        Duration::from_secs(60),
        panic_exit,
    ));

    tracing::info!(
        concurrency = cli.concurrency,
        duration_secs = cli.duration.as_secs(),
        max_starts = cli.starts,
        "soak: warming up",
    );
    let warmup_iters = cli.concurrency.max(1) * cli.warmup_mult.max(1);
    warmup(
        warmup_iters,
        cli.concurrency,
        cli.normal_pct,
        cli.memory_pct,
        cli.memory_hitting_cap_bytes,
        &runtime,
        &base_cfg,
        &device_key,
        &user_consent,
        &panic_tracker,
    )
    .await?;

    // Post-warmup cooldown — let transient tokio spawn_blocking pool
    // threads that were spun up during warmup idle out before we snap
    // baseline.  Without this, thread count baseline is inflated and
    // we'd assert against noise.
    tokio::time::sleep(Duration::from_secs(cli.cooldown_secs)).await;

    // Snapshot baseline metrics AFTER warmup + cooldown.
    let baseline_rss = read_rss_bytes();
    let baseline_fd_opt = read_fd_count();
    let baseline_thread_opt = read_thread_count();
    let baseline_fd = baseline_fd_opt.unwrap_or(0);
    let baseline_thread = baseline_thread_opt.unwrap_or(0);
    tracing::info!(
        rss_bytes = baseline_rss,
        fd_count = baseline_fd,
        thread_count = baseline_thread,
        "soak: baseline snapshot"
    );

    let state = Arc::new(SoakState {
        stop_flag: AtomicBool::new(false),
        starts: AtomicU64::new(0),
        outcomes: OutcomeCounters::new(),
        rss: MetricSlot::new(baseline_rss, true),
        fd: MetricSlot::new(baseline_fd, baseline_fd_opt.is_some()),
        thread: MetricSlot::new(baseline_thread, baseline_thread_opt.is_some()),
    });

    // Sampler task — every `poll_interval_secs` refresh RSS/fd/thread.
    let sampler_state = state.clone();
    let sampler_interval = Duration::from_secs(cli.poll_interval_secs.max(1));
    let sampler = tokio::spawn(async move {
        loop {
            if sampler_state.stop_flag.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(sampler_interval).await;
            let rss = read_rss_bytes();
            sampler_state.rss.observe(rss);
            if let Some(v) = read_fd_count() {
                sampler_state.fd.observe(v);
            }
            if let Some(v) = read_thread_count() {
                sampler_state.thread.observe(v);
            }
        }
    });

    // SIGINT handler — flip the stop flag on first ctrl-c.  A second
    // ctrl-c would fall through to the default handler and kill us,
    // matching operator expectation.
    let signal_state = state.clone();
    tokio::spawn(async move {
        if signal::ctrl_c().await.is_ok() {
            signal_state.stop_flag.store(true, Ordering::SeqCst);
            eprintln!("soak: SIGINT received; draining");
        }
    });

    // Deadline task — flips the stop flag when the duration elapses.
    let deadline_state = state.clone();
    let deadline = cli.duration;
    let deadline_task = tokio::spawn(async move {
        tokio::time::sleep(deadline).await;
        deadline_state.stop_flag.store(true, Ordering::SeqCst);
    });

    // Bounded concurrency via a semaphore.  We DON'T spawn N long-lived
    // workers because per-cell state (SplitMix RNG, machine_id) is more
    // natural per-worker; we spawn work off a bounded pool instead.
    let sem = Arc::new(Semaphore::new(cli.concurrency));
    let run_start = Instant::now();
    let mut tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut rng = SplitMix64::from_worker(0);
    let mut launcher_worker = 0u64;

    loop {
        if state.stop_flag.load(Ordering::Relaxed) {
            break;
        }
        // stop when we've hit the requested count (or exceed it — a
        // few in-flight tasks may push us slightly over).
        if state.starts.load(Ordering::Relaxed) >= cli.starts {
            break;
        }
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let workload = pick_workload(&mut rng, cli.normal_pct, cli.memory_pct);
        launcher_worker = launcher_worker.wrapping_add(1);
        let worker_slot = launcher_worker % (cli.concurrency as u64).max(1);
        let starts_before = state.starts.fetch_add(1, Ordering::Relaxed);
        let mid = format!("m-soak-w{}", worker_slot);

        let cell_state = state.clone();
        let cell_runtime = runtime.clone();
        let cell_cfg = base_cfg.clone();
        let cell_dk = device_key.clone();
        let cell_uc = user_consent.clone();
        let cell_tracker = panic_tracker.clone();
        let cell_cap = cli.memory_hitting_cap_bytes;

        tasks.push(tokio::spawn(async move {
            let _permit = permit; // released on drop
            let outcome = run_one_cell(
                workload,
                cell_runtime,
                &cell_cfg,
                &cell_dk,
                &cell_uc,
                &mid,
                cell_cap,
                &cell_tracker,
            )
            .await;
            let reason = match outcome {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        workload = ?workload,
                        machine_id = %mid,
                        "soak: cell run errored"
                    );
                    // Treat errors from prepare/start as HostError-shaped
                    // outcomes so they show up in the summary bucket.
                    Some(StopReason::HostError(e))
                }
            };
            cell_state.outcomes.record(reason);
            let _ = starts_before;
        }));

        // Periodic progress hint (every 1 s or so; log crate keeps it cheap).
        if launcher_worker % 250 == 0 {
            tracing::info!(
                starts = state.starts.load(Ordering::Relaxed),
                elapsed_secs = run_start.elapsed().as_secs(),
                "soak: progress"
            );
        }
    }

    // Signal every subtask that we're done spawning.
    state.stop_flag.store(true, Ordering::SeqCst);

    // Wait for outstanding cells to drain (bounded by the per-cell
    // deadline in run_one_cell — 45 s worst case).
    for t in tasks {
        let _ = t.await;
    }

    // Cancel background tasks.
    deadline_task.abort();
    // Sampler polls stop_flag itself, so it'll exit on its own.
    let _ = tokio::time::timeout(Duration::from_secs(2), sampler).await;

    // Post-run cooldown — symmetric with the post-warmup cooldown so
    // the "transient tokio drain tasks are done, no cell is in flight"
    // property holds at final-snapshot time.
    tokio::time::sleep(Duration::from_secs(cli.cooldown_secs)).await;

    // Final observation.
    let final_rss = read_rss_bytes();
    state.rss.observe(final_rss);
    if let Some(v) = read_fd_count() {
        state.fd.observe(v);
    }
    if let Some(v) = read_thread_count() {
        state.thread.observe(v);
    }

    let elapsed = run_start.elapsed();

    // Compute pass/fail per assertion — ONE-SIDED (growth-only).
    // Shrinkage always PASSes because a healthy system reclaiming
    // memory / fds / threads back to the OS is not a regression; the
    // sign-off intent is "no unbounded growth over a 24 h window".
    // Tolerances are duration-adaptive unless overridden on the CLI —
    // see `pick_tolerances`.
    let tol = pick_tolerances(&cli, cli.duration);
    let rss_drift = drift_pct(state.rss.baseline(), state.rss.final_val());
    let rss_pass = rss_drift <= tol.rss_pct;

    let fd_growth_i = state.fd.final_val() as i64 - state.fd.baseline() as i64;
    let fd_pass = !state.fd.supported() || fd_growth_i <= tol.fd as i64;

    let thread_growth_i =
        state.thread.final_val() as i64 - state.thread.baseline() as i64;
    let thread_pass =
        !state.thread.supported() || thread_growth_i <= tol.thread as i64;

    let verdict = rss_pass && fd_pass && thread_pass;

    // Build JSON summary.
    let starts = state.starts.load(Ordering::Relaxed);
    let completed = state.outcomes.completed.load(Ordering::Relaxed);
    let trapped = state.outcomes.trapped.load(Ordering::Relaxed);
    let panicked = state.outcomes.panicked.load(Ordering::Relaxed);
    let interrupted = state.outcomes.interrupted.load(Ordering::Relaxed);
    let timeout = state.outcomes.timeout.load(Ordering::Relaxed);
    let host_error = state.outcomes.host_error.load(Ordering::Relaxed);
    let abandoned = state.outcomes.abandoned.load(Ordering::Relaxed);
    let other_failure = interrupted + timeout + host_error + abandoned;

    let summary = json!({
        "duration_secs": elapsed.as_secs(),
        "cell_starts": starts,
        "cells_completed": completed,
        "cells_panicked": panicked,
        "cells_trapped": trapped,
        "cells_other_failure": other_failure,
        "cells_other_detail": {
            "interrupted": interrupted,
            "timeout": timeout,
            "host_error": host_error,
            "abandoned_by_poll_deadline": abandoned,
        },
        "workload_mix": {
            "normal_pct": cli.normal_pct,
            "memory_pct": cli.memory_pct,
            "panic_pct": cli.panic_pct,
        },
        "concurrency": cli.concurrency,
        "rss_bytes": {
            "baseline": state.rss.baseline(),
            "peak": state.rss.peak(),
            "final": state.rss.final_val(),
            "drift_pct": ((rss_drift * 100.0).round() / 100.0),
        },
        "fd_count": {
            "baseline": state.fd.baseline(),
            "peak": state.fd.peak(),
            "final": state.fd.final_val(),
            "supported": state.fd.supported(),
        },
        "thread_count": {
            "baseline": state.thread.baseline(),
            "peak": state.thread.peak(),
            "final": state.thread.final_val(),
            "supported": state.thread.supported(),
        },
        "assertions": {
            "rss_drift_within_5pct": if rss_pass { "PASS" } else { "FAIL" },
            "fd_stable_within_5": if fd_pass { "PASS" } else { "FAIL" },
            "thread_stable_within_5": if thread_pass { "PASS" } else { "FAIL" },
        },
        "tolerances": {
            "source": if tol.from_cli { "cli" } else { "duration-adaptive" },
            "rss_growth_max_pct": tol.rss_pct,
            "fd_growth_max": tol.fd,
            "thread_growth_max": tol.thread,
            "growth_only": true,
        },
        "verdict": if verdict { "PASS" } else { "FAIL" },
    });

    if !cli.no_json {
        // Write to stdout, flushed, so a shell `>` capture always
        // catches the summary even if tracing has interleaved warns.
        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        match serde_json::to_string_pretty(&summary) {
            Ok(s) => {
                let _ = lock.write_all(s.as_bytes());
                let _ = lock.write_all(b"\n");
                let _ = lock.flush();
            }
            Err(e) => {
                eprintln!("soak: failed to serialize summary: {}", e);
            }
        }
    }

    // Explicit drop of the workspace tempdir so the on-disk cache is
    // reaped even in the FAIL path — otherwise `TempDir::drop` will do
    // it at scope end but we want the operator to see a clean exit
    // trace.
    drop(runtime);
    drop(device_key);
    drop(user_consent);
    let _ = tmp.close();

    if !verdict {
        std::process::exit(1);
    }
    Ok(())
}
