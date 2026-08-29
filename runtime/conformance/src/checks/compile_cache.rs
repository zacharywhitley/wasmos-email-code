//! `compile_cache.*` checks — the `wasmos:compile-cache` capability
//! (ADR-0029 §22-23).
//!
//! When declared, the runtime supports round-tripping a compiled
//! component through `CompileOptions::cache_hint`:
//!
//! - First compile with `cache_hint = Some(path)` → the runtime
//!   writes a precompiled artefact at `path`.
//! - Second compile with the same `cache_hint` → the runtime reads
//!   `path` and returns a `CompiledComponent` without re-parsing
//!   the source bytes.
//!
//! Both compile calls must produce a working `CompiledComponent`
//! whose invocation semantics match a non-cached compile.

use std::env;
use std::sync::atomic::{AtomicU32, Ordering};

use wasmos_runtime_api::capability::well_known::WASMOS_COMPILE_CACHE;
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, ExecutionContext, Runtime, Value,
};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every compile-cache check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    round_trip_via_cache_hint(runtime, report).await;
}

/// Compile the `add` fixture with a cache_hint pointing at a
/// scratch path; then compile it AGAIN with the same hint and verify:
///
/// - The second compile produces a working component (positive
///   sanity — a broken cache-load path would surface as a Compilation
///   error).
/// - The second compile's component invokes correctly through
///   `call_export`.
///
/// Does NOT verify the second compile is genuinely faster (that's a
/// benchmark concern, not a correctness one) or that the cache file
/// was written (that's a filesystem-observability concern the
/// abstraction deliberately hides). Verifies the semantic contract:
/// same source + same cache_hint → equivalent behaviour.
async fn round_trip_via_cache_hint<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    if !runtime.metadata().capabilities().contains(&WASMOS_COMPILE_CACHE) {
        report.record(
            "compile_cache.round_trip_via_cache_hint",
            Outcome::Skipped(
                "runtime does not declare wasmos:compile-cache".to_string(),
            ),
        );
        return;
    }

    // Scratch path — use a per-process unique counter to avoid
    // collisions when the check runs concurrently with other suites
    // sharing tempdir.
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir();
    let cache_path = dir.join(format!(
        "wasmos-conformance-cache-{}-{n}.cwasm",
        std::process::id()
    ));
    // Clean up any leftover from a previous crashed run.
    let _ = std::fs::remove_file(&cache_path);

    let source = || ComponentSource::Bytes {
        bytes: fixtures::add_component(),
        name: Some("cache-round-trip".into()),
    };
    let opts = || CompileOptions {
        cache_hint: Some(cache_path.to_string_lossy().into_owned()),
        ..Default::default()
    };

    // First compile — cache miss → adapter writes the cache.
    let first = match runtime.compile_component(source(), opts()).await {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&cache_path);
            report.record(
                "compile_cache.round_trip_via_cache_hint",
                Outcome::Failed(format!(
                    "first compile (cache-miss path) failed: {e}"
                )),
            );
            return;
        }
    };
    let _ = first; // Not consumed further; we validate via the second compile below.

    // Second compile — cache hit → adapter deserialises from disk.
    let second = match runtime.compile_component(source(), opts()).await {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&cache_path);
            report.record(
                "compile_cache.round_trip_via_cache_hint",
                Outcome::Failed(format!(
                    "second compile (cache-hit path) failed: {e}"
                )),
            );
            return;
        }
    };

    // Verify the cache-loaded component actually works.
    let mut instance = match runtime
        .instantiate(&second, ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()))
        .await
    {
        Ok(i) => i,
        Err(e) => {
            let _ = std::fs::remove_file(&cache_path);
            report.record(
                "compile_cache.round_trip_via_cache_hint",
                Outcome::Failed(format!(
                    "instantiate of cache-loaded component failed: {e}"
                )),
            );
            return;
        }
    };

    let outcome = match instance.call_export("add", &[Value::U32(7), Value::U32(11)]).await {
        Ok(r) if r == vec![Value::U32(18)] => Outcome::Passed,
        Ok(r) => Outcome::Failed(format!(
            "cache-loaded component returned unexpected result: {r:?}"
        )),
        Err(e) => Outcome::Failed(format!("call_export on cache-loaded component failed: {e}")),
    };
    let _ = std::fs::remove_file(&cache_path);
    report.record("compile_cache.round_trip_via_cache_hint", outcome);
}
