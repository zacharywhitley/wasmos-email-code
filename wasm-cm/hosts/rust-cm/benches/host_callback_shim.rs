//! ADR-017 rec #5 followup — measure per-crossing overhead of the
//! Rust-native wasmtime host-callback shim.
//!
//! Two bench groups:
//!
//! # `host_callback_shim / elapsed_via_wasmtime_native` (proxy)
//!
//! Reuses `sandwich.component.wasm` (wasi-rs sibling checkout) which
//! imports `wasip2:host/primitives@0.1.0` — `clock-monotonic-now-ns`
//! fires from the guest's `elapsed` export. Runs `elapsed` in a
//! criterion loop with a near-zero-work host callback. This is the
//! ADR-011 native-CM pass-through path (`hosts/rust-cm/src/embedder.
//! rs`), NOT the runtime-guest-on-wasmtime path
//! (`hosts/rust-cm/src/cm_hosted_linker.rs`) that rec #5 is
//! technically about. Kept as a lower-bound proxy: the two paths
//! share the underlying wasmtime callback dispatch primitive.
//!
//! # `bench_shim_isolated / run_via_runtime_guest` (dedicated)
//!
//! Uses the `bench_provider.component.wasm` fixture (built by `just
//! build-bench-provider`) whose guest imports
//! `bench:provider/counter@0.1.0` and exports `run(iters: u32) ->
//! u64`. The bench:
//!
//! 1. Loads `wasmcm_runtime_guest.wasm` via `RuntimeGuest::new`.
//! 2. Registers a host provider for `bench:provider/counter` (arity
//!    1) + registers a callback for `func_idx 0` (`tick`) that
//!    returns a `single-u64` value frame.
//! 3. Parses `bench_provider.component.wasm`, builds an
//!    imports-frame mapping `bench:provider/counter@0.1.0` to the
//!    provider handle, instantiates.
//! 4. Calls `run(iters)` in a criterion loop. The guest loops
//!    `tick()` `iters` times, giving criterion a division-by-iters
//!    denominator for per-crossing shim cost independent of
//!    `call_export` setup overhead.
//!
//! This is the path (b) landing rec #5 actually took — every `tick`
//! call goes through the WIT-typed `wasmos:host/embedder-callbacks::
//! host-call-v2` binding, then the CmHostedLinker's shadow, then
//! CallbackRegistry lookup, then the closure. Reports per-crossing
//! cost for the exact code that ships.
//!
//! # Decision rule (from ADR-017 §Phase 3)
//!
//! - `< 20 ns` per crossing → path (b) trades nothing that matters.
//! - `20–100 ns` → grey zone; document, defer.
//! - `> 100 ns` → path (b) is dead cross-lane; rec #5 would need a
//!   fundamentally different approach.
//!
//! # Skip semantics
//!
//! Each bench emits `SKIP=<reason>` on stderr and returns criterion-
//! successful when its fixture is missing. Matches the `sandwich.rs`
//! test's skip semantics so `cargo bench --workspace` on a partial
//! checkout doesn't fail. Full local trees hit both benches.

#![allow(clippy::missing_docs_in_private_items)]

use std::env;
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};

use wasmcm_cm_host::cm_hosted_linker::ProviderCallback;
use wasmcm_cm_host::component_runtime::RuntimeGuest;
use wasmcm_cm_host::embedder::{EmbedderCallbacks, EmbedderRuntime, ImportSatisfaction};

// ---------------------------------------------------------------------------
// Fixture discovery — mirrors hosts/rust-cm/tests/sandwich.rs.
// ---------------------------------------------------------------------------

const ENV_COMPOSED: &str = "WASMCM_SANDWICH_COMPOSED";
const ENV_BENCH_PROVIDER: &str = "WASMCM_BENCH_PROVIDER";
const ENV_RUNTIME_GUEST: &str = "WASMCM_RUNTIME_GUEST";

fn locate_composed() -> Option<PathBuf> {
    if let Ok(v) = env::var(ENV_COMPOSED) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let p = root.join("../../../wasi-rs/dist/sandwich.component.wasm");
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn workspace_root() -> PathBuf {
    // hosts/rust-cm/ -> workspace root two levels up.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root reachable from crate manifest")
        .to_path_buf()
}

fn locate_bench_provider() -> Option<PathBuf> {
    if let Ok(v) = env::var(ENV_BENCH_PROVIDER) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let p = workspace_root().join("dist/bench_provider.component.wasm");
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn locate_runtime_guest() -> Option<PathBuf> {
    if let Ok(v) = env::var(ENV_RUNTIME_GUEST) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let p =
        workspace_root().join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm");
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Wire frame helpers — copy of the sandwich test's codec so the bench
// can stand alone without depending on `#[cfg(test)]` items.
// ---------------------------------------------------------------------------

const TAG_U32: u32 = 6;
const TAG_U64: u32 = 8;

fn encode_single_u32_frame(value: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&TAG_U32.to_le_bytes());
    out.extend_from_slice(&value.to_le_bytes());
    out
}

fn encode_single_u64_frame(value: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&TAG_U64.to_le_bytes());
    out.extend_from_slice(&value.to_le_bytes());
    out
}

fn decode_single_u64_frame(frame: &[u8]) -> u64 {
    assert!(
        frame.len() >= 20,
        "expected 20-byte single-u64 frame, got {}",
        frame.len()
    );
    u64::from_le_bytes(frame[12..20].try_into().unwrap())
}

// ---------------------------------------------------------------------------
// Bench callbacks — as thin as we can make them so per-crossing cost
// dominates. read_random is unused on this fixture but part of the
// EmbedderCallbacks trait shape.
// ---------------------------------------------------------------------------

struct BenchCallbacks {
    epoch: Instant,
    primitives_handle: std::sync::Mutex<Option<u32>>,
    clock_monotonic_calls: AtomicU64,
    /// Tracks entry / exit deltas so Phase 3 attribution can split
    /// "time inside the callback body" from "time above the callback"
    /// without dragging a profiler in. Kept as an atomic sum + count
    /// so criterion's per-iteration accounting stays clean.
    callback_body_ns_sum: AtomicU64,
    #[allow(dead_code)]
    unused_seed: AtomicU32,
}

impl BenchCallbacks {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            primitives_handle: std::sync::Mutex::new(None),
            clock_monotonic_calls: AtomicU64::new(0),
            callback_body_ns_sum: AtomicU64::new(0),
            unused_seed: AtomicU32::new(0),
        }
    }

    fn bind_primitives(&self, handle: u32) {
        *self.primitives_handle.lock().unwrap() = Some(handle);
    }

    fn total_calls(&self) -> u64 {
        self.clock_monotonic_calls.load(Ordering::Relaxed)
    }

    fn body_ns_sum(&self) -> u64 {
        self.callback_body_ns_sum.load(Ordering::Relaxed)
    }
}

impl EmbedderCallbacks for BenchCallbacks {
    fn host_call(
        &self,
        provider_handle: u32,
        func_idx: u32,
        _args: &[u8],
    ) -> Result<Vec<u8>, String> {
        let t0 = Instant::now();
        let primitives = *self.primitives_handle.lock().map_err(|e| e.to_string())?;
        let out = if Some(provider_handle) == primitives {
            match func_idx {
                0 | 1 => {
                    self.clock_monotonic_calls.fetch_add(1, Ordering::Relaxed);
                    Ok(encode_single_u64_frame(self.now_monotonic_ns()))
                }
                2 => Ok(encode_single_u64_frame(1)),
                _ => Err(format!("bench_provider: no func at slot {func_idx}")),
            }
        } else {
            Err(format!(
                "bench_provider: no provider handle {provider_handle}"
            ))
        };
        let elapsed = t0.elapsed().as_nanos() as u64;
        self.callback_body_ns_sum
            .fetch_add(elapsed, Ordering::Relaxed);
        out
    }

    fn now_monotonic_ns(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    fn read_random(&self, _len: u32) -> Vec<u8> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// The bench.
// ---------------------------------------------------------------------------

fn bench_elapsed(c: &mut Criterion) {
    let Some(composed_path) = locate_composed() else {
        eprintln!(
            "SKIP=sandwich.component.wasm missing — set {ENV_COMPOSED}=/path or build it \
             in the wasi-rs sibling with `just build-sandwich`."
        );
        return;
    };
    let component_bytes = match std::fs::read(&composed_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!(
                "SKIP=sandwich unreadable at {}: {e}",
                composed_path.display()
            );
            return;
        }
    };

    let callbacks = Arc::new(BenchCallbacks::new());
    let mut runtime = match EmbedderRuntime::new(callbacks.clone()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("SKIP=EmbedderRuntime::new failed: {e:?}");
            return;
        }
    };
    let primitives_provider =
        match runtime.register_host_provider("wasip2:host/primitives@0.1.0", 3) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("SKIP=register primitives failed: {e:?}");
                return;
            }
        };
    callbacks.bind_primitives(primitives_provider.handle());
    let poll_provider = match runtime.register_host_provider("wasi:io/poll@0.2.3", 0) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("SKIP=register poll failed: {e:?}");
            return;
        }
    };
    let imports = [
        ImportSatisfaction::new("wasip2:host/primitives@0.1.0", &primitives_provider),
        ImportSatisfaction::new("wasi:io/poll@0.2.3", &poll_provider),
    ];
    let instance = match runtime.instantiate(&component_bytes, &imports) {
        Ok(i) => i,
        Err(e) => {
            eprintln!(
                "SKIP=instantiate failed: {code:?}: {msg}",
                code = e.code,
                msg = e.message
            );
            return;
        }
    };

    let arg_frame = encode_single_u64_frame(0);

    // Warmup pass — confirms the fixture actually invokes the
    // callback and reports the observed call count so a maintainer
    // can gut-check the per-elapsed callback ratio.
    let calls_before = callbacks.total_calls();
    let _ = instance
        .call_export(&mut runtime, "elapsed", &arg_frame)
        .expect("warmup elapsed call must succeed");
    let calls_per_elapsed = callbacks.total_calls() - calls_before;
    let observed_body_ns_before = callbacks.body_ns_sum();
    eprintln!(
        "[bench-info] calls_per_elapsed={calls_per_elapsed} (used to divide reported ns/iter)"
    );

    let mut group = c.benchmark_group("host_callback_shim");
    group.throughput(Throughput::Elements(calls_per_elapsed.max(1)));
    group.bench_function("elapsed_via_wasmtime_native", |b| {
        b.iter(|| {
            let out = instance
                .call_export(&mut runtime, "elapsed", &arg_frame)
                .expect("elapsed must succeed under bench");
            black_box(decode_single_u64_frame(&out));
        });
    });
    group.finish();

    // Post-bench attribution — body_ns_sum accumulated across every
    // callback invocation. Reported alongside criterion's totals so
    // the reader can subtract "time inside callback body" from
    // "per-iteration wall time" to estimate the shim + wasmtime-call
    // overhead. Not a precise attribution — the callback body
    // timestamps also include the `Instant::now()` cost pair, which
    // is a ~20 ns floor on macOS arm64. Subtract accordingly.
    let total_calls = callbacks.total_calls();
    let total_body_ns = callbacks.body_ns_sum() - observed_body_ns_before;
    if total_calls > 0 {
        let avg_body_ns = total_body_ns / total_calls;
        eprintln!(
            "[bench-info] total_callback_invocations={total_calls} \
             callback_body_avg_ns={avg_body_ns} \
             (subtract ~20 ns Instant::now() pair to estimate real body cost)"
        );
    }
}

// ---------------------------------------------------------------------------
// bench_shim_isolated — the ADR-017 blueprint fixture: bench_provider
// guest looping `tick()` N times inside one call_export, so criterion
// divides per-iter cost by iters to get per-crossing shim overhead
// independent of surrounding call_export setup.
// ---------------------------------------------------------------------------

/// Iterations of `tick()` per `run()` invocation. Chosen to amortise
/// call_export setup + result-frame decode across many crossings so
/// the per-crossing number dominates the reported ns/iter. A sweep
/// (100 / 1000 / 10000) is documented in ADR-017 §Phase 2 for the
/// followup measurement — start with the middle value here.
const ISOLATED_ITERS: u32 = 1000;

fn bench_shim_isolated(c: &mut Criterion) {
    let Some(runtime_guest_path) = locate_runtime_guest() else {
        eprintln!(
            "SKIP=wasmcm_runtime_guest.wasm missing — set {ENV_RUNTIME_GUEST}=/path or run \
             `just build-runtime-guest`."
        );
        return;
    };
    let Some(bench_provider_path) = locate_bench_provider() else {
        eprintln!(
            "SKIP=bench_provider.component.wasm missing — set {ENV_BENCH_PROVIDER}=/path or run \
             `just build-bench-provider`."
        );
        return;
    };
    let runtime_guest_bytes = match std::fs::read(&runtime_guest_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!(
                "SKIP=runtime-guest unreadable at {}: {e}",
                runtime_guest_path.display()
            );
            return;
        }
    };
    let bench_provider_bytes = match std::fs::read(&bench_provider_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!(
                "SKIP=bench_provider unreadable at {}: {e}",
                bench_provider_path.display()
            );
            return;
        }
    };

    let rg = match RuntimeGuest::new(&runtime_guest_bytes) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("SKIP=RuntimeGuest::new failed: {e:?}");
            return;
        }
    };

    // Provider handle for the guest's `bench:provider/counter@0.1.0`
    // import. Arity 1 — one func (`tick`).
    let provider_handle = match rg.register_host_provider("bench:provider/counter@0.1.0", 1) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("SKIP=register_host_provider failed: {e:?}");
            return;
        }
    };

    // Callback for `tick`. Shared state: an atomic counter incremented
    // once per crossing so a post-run assertion can verify the shim
    // actually fired ISOLATED_ITERS × outer-iters times. The returned
    // value frame is a single u64 (matches `tick: func() -> u64`).
    let crossings = Arc::new(AtomicU64::new(0));
    let crossings_cb = crossings.clone();
    let epoch = Instant::now();
    let tick_cb: ProviderCallback = Arc::new(move |_args| {
        crossings_cb.fetch_add(1, Ordering::Relaxed);
        let ns = u64::try_from(epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        Ok(encode_single_u64_frame(ns))
    });
    if let Err(e) = rg.register_provider_callback(provider_handle, 0, tick_cb) {
        eprintln!("SKIP=register_provider_callback failed: {e:?}");
        return;
    }

    // Parse + instantiate the bench_provider guest with an imports
    // frame mapping `bench:provider/counter@0.1.0` → provider_handle.
    // build_imports_frame writes name buffers into runtime-guest
    // memory as a side effect (see its docstring); leaked bytes are
    // small and per-instantiate.
    let component_handle = match rg.parse_component(&bench_provider_bytes) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("SKIP=parse bench_provider failed: {e:?}");
            return;
        }
    };
    let imports_frame =
        match rg.build_imports_frame(&[("bench:provider/counter@0.1.0", provider_handle)]) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("SKIP=build_imports_frame failed: {e:?}");
                return;
            }
        };
    let instance_handle =
        match rg.instantiate_component_with_imports(component_handle, &imports_frame) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("SKIP=instantiate_component_with_imports failed: {e:?}");
                return;
            }
        };

    let arg_frame = encode_single_u32_frame(ISOLATED_ITERS);

    // Warmup / sanity check: one call, verify the crossings counter
    // moved by exactly ISOLATED_ITERS.
    let before = crossings.load(Ordering::Relaxed);
    let out = rg
        .call_export(instance_handle, "run", &arg_frame)
        .expect("bench_provider `run` must succeed");
    let after = crossings.load(Ordering::Relaxed);
    let observed = after - before;
    assert_eq!(
        observed,
        u64::from(ISOLATED_ITERS),
        "guest reported wrong crossing count — expected {ISOLATED_ITERS}, got {observed}"
    );
    // The `run` return frame is a single-u64 (XOR-fold accumulator).
    // Basic shape check keeps the fixture honest.
    let bytes = out.expect("run must return a value frame");
    let _acc = decode_single_u64_frame(&bytes);

    let mut group = c.benchmark_group("bench_shim_isolated");
    group.throughput(Throughput::Elements(u64::from(ISOLATED_ITERS)));
    group.bench_function("run_via_runtime_guest", |b| {
        b.iter(|| {
            let out = rg
                .call_export(instance_handle, "run", &arg_frame)
                .expect("run must succeed under bench");
            black_box(decode_single_u64_frame(&out.expect("value frame")));
        });
    });
    group.finish();

    eprintln!(
        "[bench-info] bench_shim_isolated total_crossings={} (divide reported ns/iter by \
         {ISOLATED_ITERS} to get per-crossing cost; Throughput::Elements already normalises)",
        crossings.load(Ordering::Relaxed)
    );
}

criterion_group!(benches, bench_elapsed, bench_shim_isolated);
criterion_main!(benches);
