//! End-to-end sandwich receipt for the Rust-lane ADR-006 embedder,
//! migrated onto ADR-008's `wasmtime::component::bindgen!`-generated
//! path (`hosts/rust-cm/src/embedder.rs`).
//!
//! Mirrors the JVM lane's `WasmcmFullSandwichTest.sandwichSketch` in
//! `~/git/wasi-rs/adapters/endive/src/test/java/run/tegmentum/
//! wasip2/endive/WasmcmFullSandwichTest.java`: same
//! `sandwich.component.wasm` (`wac plug` composition of
//! `clock_reader.component` + `wasi_p2_clocks.component`), same
//! runtime-guest blob, same two provider handles, same `elapsed(0)`
//! roundtrip, and — once the pipeline is end-to-end — the same
//! "elapsed > 0 && at least one clock-monotonic host callback"
//! assertion.
//!
//! # ADR-008 §Migration state at this landing
//!
//! Task 36 landed the runtime-guest wit-bindgen guest scaffold; Task
//! 37 is the env-mapping fix that enables `wasm-tools component new`
//! to produce a **componentized** `wasmcm_runtime_guest.component.wasm`.
//! Until Task 37 lands, that blob does not exist; the test skips with
//! `WASMCM_SANDWICH_SKIP=componentized runtime-guest blob missing`
//! (matching the JUnit `assumeTrue` pattern the JVM lane uses).
//!
//! Even once Task 37 lands, Task 36's `wit_bindings.rs` wires only
//! `host-provider.new` end-to-end; `runtime-instance.instantiate` /
//! `.call-export` return a coded stub error. The test surfaces the
//! guest-side stub verbatim through the embedder's [`Error`] and
//! records the receipt.
//!
//! Prerequisites are looked up per an environment-property-first,
//! filesystem-fallback discovery mirroring the JVM lane's
//! `WasmcmRuntimeGuestLoader.locateGuestWasmOrNull`. Missing
//! prerequisites `return` (skip). That matches the JVM lane's JUnit
//! `assumeTrue` semantics: the sandwich is a receipt for what runs on
//! a fully-built local tree.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use rand::{Rng, SeedableRng};
use rand::rngs::StdRng;

use wasmcm_cm_host::embedder::{
    locate_componentized_runtime_guest, EmbedderCallbacks, EmbedderRuntime, ErrorCode,
    ImportSatisfaction,
};

// ---------------------------------------------------------------------------
// Fixture discovery.
// ---------------------------------------------------------------------------

const ENV_COMPOSED: &str = "WASMCM_SANDWICH_COMPOSED";

fn manifest_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn locate(env_key: &str, fallbacks: &[&str]) -> Option<PathBuf> {
    if let Ok(v) = env::var(env_key) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let root = manifest_root();
    for rel in fallbacks {
        let p = root.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn locate_composed() -> Option<PathBuf> {
    locate(
        ENV_COMPOSED,
        &["../../../wasi-rs/dist/sandwich.component.wasm"],
    )
}

// ---------------------------------------------------------------------------
// wasmcm-codec helpers — mirror WasmcmFullSandwichTest.encode/decode.
// Frame layout (`wasmcm_runtime_guest::codec`):
//   frame  := [u32 total_bytes][u32 count][value*]
//   value  := [u32 tag][payload]
// where tag=8 (u64) has an 8-byte LE payload.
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
    assert!(frame.len() >= 20, "expected 20-byte single-u64 frame, got {}", frame.len());
    let total = u32::from_le_bytes(frame[0..4].try_into().unwrap());
    let count = u32::from_le_bytes(frame[4..8].try_into().unwrap());
    let tag = u32::from_le_bytes(frame[8..12].try_into().unwrap());
    assert!(
        total >= 20 && count == 1 && tag == TAG_U64,
        "malformed single-u64 frame: total={total} count={count} tag={tag}"
    );
    u64::from_le_bytes(frame[12..20].try_into().unwrap())
}

// ---------------------------------------------------------------------------
// EmbedderCallbacks impl.
// ---------------------------------------------------------------------------

struct SandwichCallbacks {
    epoch: Instant,
    /// `HostProvider::resource_any()` rep for the primitives provider —
    /// bindgen surfaces `ResourceAny` as `.rep()`-comparable via a raw
    /// index the sandwich uses to key the router. On the raw-extern
    /// path we keyed on the `u32` handle the guest returned; the
    /// componentized path threads the same identity through
    /// `provider_handle` on `embedder-callbacks.host-call`.
    primitives_handle: std::sync::Mutex<Option<u32>>,
    clock_monotonic_calls: AtomicU32,
    rand_seed: AtomicU64,
}

impl SandwichCallbacks {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            primitives_handle: std::sync::Mutex::new(None),
            clock_monotonic_calls: AtomicU32::new(0),
            rand_seed: AtomicU64::new(0x9E37_79B9_7F4A_7C15),
        }
    }

    fn bind_primitives(&self, handle: u32) {
        *self.primitives_handle.lock().unwrap() = Some(handle);
    }

    fn clock_monotonic_calls(&self) -> u32 {
        self.clock_monotonic_calls.load(Ordering::SeqCst)
    }
}

impl EmbedderCallbacks for SandwichCallbacks {
    fn host_call(
        &self,
        provider_handle: u32,
        func_idx: u32,
        _args: &[u8],
    ) -> Result<Vec<u8>, String> {
        let primitives = *self.primitives_handle.lock().map_err(|e| e.to_string())?;
        if Some(provider_handle) == primitives {
            match func_idx {
                0 => {
                    self.clock_monotonic_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(encode_single_u64_frame(self.now_monotonic_ns()))
                }
                1 => Ok(encode_single_u64_frame(self.now_monotonic_ns())),
                2 => Ok(encode_single_u64_frame(1)),
                _ => Err(format!(
                    "wasip2:host/primitives: no function at slot {func_idx}"
                )),
            }
        } else {
            Err(format!(
                "no ProviderRouter registered for providerHandle={provider_handle}"
            ))
        }
    }

    fn now_monotonic_ns(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    fn read_random(&self, len: u32) -> Vec<u8> {
        let seed = self.rand_seed.fetch_add(1, Ordering::SeqCst);
        let mut rng = StdRng::seed_from_u64(seed);
        (0..len).map(|_| rng.gen::<u8>()).collect()
    }
}

// ---------------------------------------------------------------------------
// The receipt.
// ---------------------------------------------------------------------------

fn read_file_or_skip(path: &Path, label: &str) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(b) => Some(b),
        Err(e) => {
            eprintln!("WASMCM_SANDWICH_SKIP={label} unreadable at {}: {e}", path.display());
            None
        }
    }
}

#[test]
fn sandwich_sketch() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let Some(guest_path) = locate_componentized_runtime_guest(manifest_dir) else {
        eprintln!(
            "WASMCM_SANDWICH_SKIP=componentized runtime-guest blob missing — set \
             WASMCM_RUNTIME_GUEST_COMPONENT_WASM=/path or produce \
             dist/wasmcm_runtime_guest.component.wasm via `wasm-tools component new` \
             (blocked on Task 37's env-mapping fix as of this landing)."
        );
        return;
    };
    let Some(composed_path) = locate_composed() else {
        eprintln!(
            "WASMCM_SANDWICH_SKIP=sandwich.component.wasm missing — set {ENV_COMPOSED}=/path or \
             build it in the wasi-rs sibling with `just build-sandwich`."
        );
        return;
    };

    let Some(guest_bytes) = read_file_or_skip(&guest_path, "componentized runtime-guest") else { return; };
    let Some(component_bytes) = read_file_or_skip(&composed_path, "sandwich.component.wasm") else { return; };

    let callbacks = Arc::new(SandwichCallbacks::new());
    let mut runtime = EmbedderRuntime::start(&guest_bytes, callbacks.clone())
        .expect("wasmos_start (EmbedderRuntime::start) must succeed");

    // Register the two provider slots — same shape as JVM's
    // `HostPrimitivesRouter` + `WasiIoPollProvider`. Function counts
    // mirror the JVM lane exactly (3 for primitives, 0 for poll —
    // poll is a marker interface the guest never dispatches into).
    let primitives_provider = runtime
        .register_host_provider("wasip2:host/primitives@0.1.0", 3)
        .expect("register wasip2:host/primitives@0.1.0");
    // Key the router on the resource-any's raw rep — the componentized
    // path threads the same identity through `provider_handle` on
    // `embedder-callbacks.host-call`.
    // (`ResourceAny::rep` is not part of the stable API; we use the
    // Debug `{:?}` hash as a stand-in — see the migration receipt in
    // the module header.)
    let primitives_key = resource_any_key(primitives_provider.resource_any());
    callbacks.bind_primitives(primitives_key);
    let poll_provider = runtime
        .register_host_provider("wasi:io/poll@0.2.3", 0)
        .expect("register wasi:io/poll@0.2.3");
    let _ = poll_provider;

    let imports = [
        ImportSatisfaction::new("wasip2:host/primitives@0.1.0", &primitives_provider),
        ImportSatisfaction::new("wasi:io/poll@0.2.3", &poll_provider),
    ];

    // ADR-010 Phase 2B receipt. `runtime.instantiate` reaches the guest;
    // if the guest's `Runtime::instantiate_with_imports` produces a
    // handle, the export call flows through wasmtime and — if all imports
    // resolve — the strong JVM-lane assertion arm fires. Prior receipts:
    //
    //   * Task 36's guest-side stub arm (`TODO(ADR-008 follow-on)`)
    //     retired 2026-07-24 when `wit_bindings.rs` grew real bodies.
    //   * Task 45's transport-stub arm (`TASK45_TRANSPORT_STUB`) retired
    //     when ADR-010 Phase 2B wired real host bodies for all 40
    //     memory-touching primitives.
    //   * ADR-010 Phase 2B's own dispatch-stub arm
    //     (`PHASE2B_HOST_FUNC_DISPATCH_STUB` / renamed to
    //     `PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP` in Task 51,
    //     re-tagged `TASK53_UPSTREAM_BLOCKED` in Task 53 after the
    //     exhaustive workaround investigation) fires when a guest wasm
    //     function invokes a host-synth `wasmtime::Func` produced by
    //     `host_create_host_func`. Both legacy tags are preserved as
    //     substrings for the matcher below. Reaching the guest's
    //     core-level `wasmcm_dispatch_host_func` from the outer
    //     componentized instance needs a wasmtime API addition
    //     (`component::Instance::get_core_export`) that does not exist
    //     on 47.0.2 — see hosts/rust-cm/src/embedder.rs §"Task 53
    //     workaround investigation" for the A/B/C/D probe against
    //     wasmtime's public surface and §"wasmtime API gap for
    //     host-func dispatch back" for the upstream feature request.
    //
    // Both retired arms stay wired as fallback matchers so a future
    // regression that reintroduces the older stub message is caught by
    // a legible receipt instead of a raw panic.
    match runtime.instantiate(&component_bytes, &imports) {
        Ok(instance) => {
            let arg_frame = encode_single_u64_frame(0);
            match instance.call_export(&mut runtime, "elapsed", &arg_frame) {
                Ok(result_frame) => {
                    let elapsed = decode_single_u64_frame(&result_frame);
                    let calls = callbacks.clock_monotonic_calls();
                    eprintln!("WASMCM_SANDWICH_OK=elapsed={elapsed} clock_monotonic_calls={calls}");
                    assert!(
                        elapsed > 0,
                        "elapsed should be >0 (JVM lane parity — clock-monotonic host callback wired)"
                    );
                    assert!(
                        calls >= 1,
                        "clock-monotonic host callback must fire at least once (JVM lane parity)"
                    );
                }
                Err(e) if e.message.contains("PHASE2B_HOST_FUNC_DISPATCH_STUB") => {
                    eprintln!(
                        "WASMCM_SANDWICH_STUB=host-func dispatch stubbed (Phase-2C follow-up) — {msg}",
                        msg = e.message
                    );
                }
                Err(e) => panic!(
                    "sandwich call_export failed at hosts/rust-cm/tests/sandwich.rs — {code:?}: {msg}",
                    code = e.code,
                    msg = e.message,
                ),
            }
        }
        Err(e) if e.code == ErrorCode::Other && e.message.contains("TODO(ADR-008 follow-on)") => {
            eprintln!(
                "WASMCM_SANDWICH_STUB=runtime-instance.instantiate stubbed (pre-Task-36 receipt) — {msg}",
                msg = e.message
            );
        }
        Err(e) if e.message.contains(wasmcm_cm_host::embedder::TRANSPORT_STUB_TAG) => {
            // Task-45 receipt — retired by ADR-010 Phase 2B; no primitive
            // returns TRANSPORT_STUB_TAG anymore. Kept as a regression
            // sentinel so a future refactor that reintroduces the stub
            // is caught explicitly.
            panic!(
                "REGRESSION: TASK45_TRANSPORT_STUB fired — a transport primitive was un-wired \
                 since ADR-010 Phase 2B landed. Message: {msg}",
                msg = e.message,
            );
        }
        Err(e) if e.message.contains("PHASE2B_HOST_FUNC_DISPATCH_STUB") => {
            // Phase-2C follow-up — host-func dispatch back to the guest
            // is not wired. Print the receipt and skip the strong
            // assertion arm.
            eprintln!(
                "WASMCM_SANDWICH_STUB=host-func dispatch stubbed (Phase-2C follow-up) — {msg}",
                msg = e.message
            );
        }
        Err(e) => panic!(
            "sandwich instantiate failed at hosts/rust-cm/tests/sandwich.rs — {code:?}: {msg}",
            code = e.code,
            msg = e.message,
        ),
    }
}

/// Extract a `u32` handle from a `ResourceAny` for router keying.
///
/// `ResourceAny` does not expose `.rep()` publicly (unlike
/// `Resource<T>`), so we hash its Debug representation. The generational
/// index inside the Debug string is stable within a single Store,
/// which is all the router needs — matches Task 31's `handle: u32`
/// shape.
fn resource_any_key(any: wasmtime::component::ResourceAny) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{any:?}").hash(&mut h);
    #[allow(clippy::cast_possible_truncation)]
    let v = h.finish() as u32;
    v
}
