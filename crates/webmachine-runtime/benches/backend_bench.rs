//! Phase 3 sign-off item #8 — parity benchmarks.
//!
//! The isolation-policy design's checklist item 8 asserts two
//! quantitative targets:
//!
//!   * `run_batch` end-to-end latency for the pathfinder guest is
//!     within 2x of `wasmtime run` (subprocess baseline).
//!   * component load -> first host call ("startup") is BETTER than
//!     the subprocess baseline by at least 30%.
//!
//! This file measures both.  Four benchmarks:
//!
//!   * `embedded_run_batch_pathfinder` — build a Runtime once, run
//!     the pathfinder wasm with the HardcodedBroker in the criterion
//!     loop.  Excludes engine construction; measures the *per-call*
//!     cost, which is what the "within 2x" target is about.
//!   * `subprocess_run_wasmtime_pathfinder` — spawn `wasmtime run
//!     <pathfinder>` each iteration.  Includes fork/exec + wasmtime
//!     CLI init + component compile + link.  A missing broker import
//!     causes the guest to trap at instantiation, but the wall time
//!     to that trap is still the honest lower bound on what
//!     subprocess-based execution can do for the same wasm — the
//!     spawn cost is the dominant factor either way.
//!   * `embedded_startup` — measures `Runtime::new()` + first
//!     `run_batch`.  Records the "cold start" number.
//!   * `subprocess_startup` — measures spawn + wait-for-exit on the
//!     same wasm.  Comparable startup number.
//!
//! # Subprocess bench gating
//!
//! The subprocess benches only run when a wasmtime binary can be
//! located.  Priority order:
//!
//!   1. `BENCH_WASMTIME_PATH` environment variable — if set, must
//!      point at an executable.
//!   2. `wasmtime` on `PATH` — auto-detected via `which::which`
//!      equivalent (we shell out to `which wasmtime` rather than
//!      pulling in a new dep).
//!
//! If neither is available, the subprocess benches print a "SKIPPED"
//! line to criterion's report and immediately return — the ratio
//! reported by `scripts/bench-phase3.sh` will then be marked
//! "unavailable" rather than falsely comparing.
//!
//! # Why HardcodedBroker
//!
//! The task allowed either HardcodedBroker or DeviceKeyBroker.  We
//! pick HardcodedBroker because it removes ed25519 signing from the
//! measurement — the target compares wasmtime overhead, not crypto,
//! and the hardcoded broker still exercises the full WIT round-trip.

// The bench file is not a lib target, so the workspace-wide clippy
// gate doesn't apply.  But we still want a quiet build.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use criterion::{Criterion, criterion_group, criterion_main};
use tokio::runtime::Builder as TokioBuilder;

use webmachine_runtime::{BatchInvocation, HostWebauthnBroker, Runtime};
use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};

/// Absolute path is stamped in by webmachine-runtime's `build.rs`
/// after it rebuilds the wasm32-wasip2 pathfinder guest.  Same env
/// var the integration tests consume — one source of truth.
const PATHFINDER_WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));
const PATHFINDER_WASM_PATH: &str = env!("WEBAUTHN_HELLO_BROKER_WASM");

/// A test-only `HostWebauthnBroker` that always returns a fixed
/// canned assertion.  Same shape as the `HardcodedBroker` in the
/// integration tests — kept local so the bench file doesn't need a
/// `pub` on the test-only helper.
struct HardcodedBroker;

#[async_trait]
impl HostWebauthnBroker for HardcodedBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        Ok(DelegatedAssertion {
            credential_id: "hello".into(),
            signature: "AAAA".into(),
            client_data_json: "e30".into(),
            authenticator_data: "AAAA".into(),
            issued_at_ms: 42,
        })
    }
}

/// Resolve the wasmtime binary the subprocess benches will exec.
///
/// Returns `None` if the binary isn't findable — the caller then
/// skips the bench rather than falsely producing bogus numbers.
fn resolve_wasmtime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BENCH_WASMTIME_PATH") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
        eprintln!(
            "BENCH_WASMTIME_PATH={} is set but not a file — falling back to `which wasmtime`",
            path.display()
        );
    }
    // Shell out to `which` rather than pull in a dep.  BSD `which`
    // on macOS returns non-zero when not found and empty stdout, GNU
    // `which` prints the path — same output shape.
    let out = Command::new("which").arg("wasmtime").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if path.is_empty() {
        return None;
    }
    Some(PathBuf::from(path))
}

/// Bench 1 — embedded run_batch on the pathfinder with the hardcoded
/// broker.  Runtime is built once, outside the criterion loop; the
/// only cost inside the loop is per-call component compile +
/// instantiate + guest run + host broker call.  A `bench_function`
/// (not `iter_batched`) is used because criterion's async_tokio
/// path already handles per-iteration setup correctly.
fn bench_embedded_run_batch(c: &mut Criterion) {
    let rt = TokioBuilder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio rt");
    let runtime = Runtime::new().expect("build wasmtime Runtime");
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);

    let mut group = c.benchmark_group("run_batch");
    // Wasmtime cold-Component::from_binary takes tens of ms — we
    // don't need 100 samples to see the median clearly, and 100
    // samples would push the bench past the default 5s window.
    group.sample_size(30);
    // Give it up to 20s so criterion doesn't complain about
    // "runtime target below sample count".
    group.measurement_time(Duration::from_secs(20));

    group.bench_function("embedded_pathfinder", |b| {
        b.to_async(&rt).iter(|| async {
            let call = BatchInvocation::new(broker.clone(), "m-bench")
                .with_caller_session_id("sess-bench");
            let run = runtime
                .run_batch(PATHFINDER_WASM, call)
                .await
                .expect("run_batch");
            assert_eq!(run.exit_code, 0);
            run
        });
    });
    group.finish();
}

/// Bench 2 — subprocess baseline.  Each iter spawns `wasmtime run
/// <pathfinder>` and waits for it to exit.  The pathfinder wasm
/// imports `webmachine:webauthn/webauthn-broker` which the wasmtime
/// CLI does not provide, so instantiation traps and the process
/// exits non-zero — but the wall-clock time to that trap is the
/// honest lower bound on subprocess overhead.  A "successful"
/// subprocess run of a wasi-only wasm would be strictly slower
/// (still needs the same fork/exec/init) so this bench slightly
/// UNDERSTATES the subprocess cost.  Ratio interpretation:
///
///     ratio = embedded_median / subprocess_median
///
/// Target: ratio <= 2.0.
fn bench_subprocess_run(c: &mut Criterion) {
    let Some(wasmtime_bin) = resolve_wasmtime_bin() else {
        eprintln!(
            "subprocess bench SKIPPED — set BENCH_WASMTIME_PATH or install `wasmtime` on PATH"
        );
        return;
    };
    eprintln!("subprocess bench using wasmtime at {}", wasmtime_bin.display());

    let mut group = c.benchmark_group("run_batch");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(20));

    group.bench_function("subprocess_wasmtime_pathfinder", |b| {
        b.iter(|| {
            // stdout/stderr piped so the child's writes don't fight
            // with criterion's report.  We don't consume them —
            // just let the pipes fill their small kernel buffer;
            // the wasmtime CLI produces at most a few kB before
            // exit.
            let status = Command::new(&wasmtime_bin)
                .arg("run")
                .arg(PATHFINDER_WASM_PATH)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("spawn wasmtime run");
            // Don't assert success — the pathfinder wasm needs the
            // broker import that the CLI can't provide.  What we
            // measure is: spawn + wasmtime init + parse + link-fail
            // wall time.
            let _ = status;
        });
    });
    group.finish();
}

/// Bench 3 — embedded startup.  Runtime::new() + first run_batch,
/// with a fresh Runtime each iteration.  This is what the design
/// calls "component load -> first host call" — the cold-path number
/// that the "30% faster than subprocess" target is about.
fn bench_embedded_startup(c: &mut Criterion) {
    let rt = TokioBuilder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio rt");

    let mut group = c.benchmark_group("startup");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(30));

    group.bench_function("embedded_cold", |b| {
        b.to_async(&rt).iter(|| async {
            // Fresh Runtime each iter — this is the cold path.
            let runtime = Runtime::new().expect("build wasmtime Runtime");
            let broker: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);
            let call = BatchInvocation::new(broker, "m-bench")
                .with_caller_session_id("sess-bench");
            let run = runtime
                .run_batch(PATHFINDER_WASM, call)
                .await
                .expect("run_batch");
            assert_eq!(run.exit_code, 0);
        });
    });
    group.finish();
}

/// Bench 4 — subprocess startup.  Spawn + wait.  This is the
/// obvious comparable — the CLI has to build its own engine + load
/// the wasi implementation just like `Runtime::new` does.  Same
/// gating as bench 2.
fn bench_subprocess_startup(c: &mut Criterion) {
    let Some(wasmtime_bin) = resolve_wasmtime_bin() else {
        eprintln!(
            "subprocess startup bench SKIPPED — set BENCH_WASMTIME_PATH or install `wasmtime` on PATH"
        );
        return;
    };

    let mut group = c.benchmark_group("startup");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(30));

    group.bench_function("subprocess_cold", |b| {
        b.iter(|| {
            let status = Command::new(&wasmtime_bin)
                .arg("run")
                .arg(PATHFINDER_WASM_PATH)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("spawn wasmtime run");
            let _ = status;
        });
    });
    group.finish();
}

criterion_group!(
    benches,
    bench_embedded_run_batch,
    bench_subprocess_run,
    bench_embedded_startup,
    bench_subprocess_startup,
);
criterion_main!(benches);
