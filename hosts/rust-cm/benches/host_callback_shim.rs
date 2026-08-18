//! ADR-017 rec #5 followup — measure per-crossing overhead of the
//! Rust-native wasmtime host-callback shim.
//!
//! **What this measures.** Reuses the `sandwich.component.wasm`
//! fixture (from the wasi-rs sibling checkout) which imports
//! `wasip2:host/primitives@0.1.0` — three funcs, `clock-monotonic-now-ns`
//! fires from the guest's `elapsed` export. Runs `elapsed` in a
//! criterion loop with a near-zero-work host callback (fetch epoch
//! nanos + `AtomicU64::fetch_add`) and reports per-invocation cost.
//!
//! **What it does NOT measure.** This is the ADR-011 native-CM
//! pass-through path (`hosts/rust-cm/src/embedder.rs`), NOT the
//! runtime-guest-on-wasmtime path (`hosts/rust-cm/src/cm_hosted_linker.rs`)
//! that rec #5 is technically about. The two paths share the
//! underlying wasmtime callback dispatch primitive, so
//! wasmtime-native cost measured here is the empirical lower bound
//! for what a wit-bindgen-generated shim in path (b) would achieve —
//! if this comes in <20 ns/crossing, path (b) is likely viable
//! Rust-first; if this comes in >100 ns/crossing, no LTO-inlined
//! wit-bindgen shim will do better and path (b) is dead cross-lane.
//! See ADR-017 §"Update 2026-08-18 — measurement plan" §Phase 3.
//!
//! **Fixture requirement.** `sandwich.component.wasm` under the
//! wasi-rs sibling checkout, or `WASMCM_SANDWICH_COMPOSED` pointing
//! at one. Skips (returns criterion-successful) if the fixture is
//! missing — matches the `sandwich.rs` test's skip semantics so
//! `cargo bench --workspace` on a partial checkout doesn't fail.

#![allow(clippy::missing_docs_in_private_items)]

use std::env;
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};

use wasmcm_cm_host::embedder::{
    EmbedderCallbacks, EmbedderRuntime, ImportSatisfaction,
};

// ---------------------------------------------------------------------------
// Fixture discovery — mirrors hosts/rust-cm/tests/sandwich.rs.
// ---------------------------------------------------------------------------

const ENV_COMPOSED: &str = "WASMCM_SANDWICH_COMPOSED";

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

// ---------------------------------------------------------------------------
// Wire frame helpers — copy of the sandwich test's codec so the bench
// can stand alone without depending on `#[cfg(test)]` items.
// ---------------------------------------------------------------------------

const TAG_U64: u32 = 8;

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
            Err(format!("bench_provider: no provider handle {provider_handle}"))
        };
        let elapsed = t0.elapsed().as_nanos() as u64;
        self.callback_body_ns_sum.fetch_add(elapsed, Ordering::Relaxed);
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
            eprintln!("SKIP=sandwich unreadable at {}: {e}", composed_path.display());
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
    let primitives_provider = match runtime.register_host_provider("wasip2:host/primitives@0.1.0", 3)
    {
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
            eprintln!("SKIP=instantiate failed: {code:?}: {msg}", code = e.code, msg = e.message);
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
    eprintln!("[bench-info] calls_per_elapsed={calls_per_elapsed} (used to divide reported ns/iter)");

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

criterion_group!(benches, bench_elapsed);
criterion_main!(benches);
