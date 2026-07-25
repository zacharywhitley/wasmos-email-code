//! End-to-end sandwich receipt for the ADR-011 native-CM pass-through
//! (`hosts/rust-cm/src/embedder.rs`).
//!
//! Under ADR-011 the Rust CM lane loads
//! `~/git/wasi-rs/dist/sandwich.component.wasm` directly into
//! `wasmtime::component::Component` and lets wasmtime's native CM run
//! the composition — no `wasmcm_runtime_guest.wasm` involvement.
//! Sandwich reaches `elapsed > 0 && clock_monotonic_calls >= 1`
//! because wasmtime handles the callback re-entry that Task 51/65
//! could not survive on the runtime-guest-on-wasmtime consumer path.
//!
//! # Fixture
//!
//! `sandwich.component.wasm` = `wac plug` composition of
//! `clock_reader.component.wasm` (imports
//! `wasi:clocks/monotonic-clock@0.2.3`) + `wasi_p2_clocks.component.wasm`
//! (satisfies the clock import, itself imports
//! `wasip2:host/primitives@0.1.0` for the clock-monotonic-now-ns
//! syscall and `wasi:io/poll@0.2.3` for a pollable marker). The
//! composed sandwich still imports both `wasip2:host/primitives` (3
//! funcs) and `wasi:io/poll` (0 funcs, resource-only) — the sandwich
//! satisfies the primitives import via `SandwichCallbacks::host_call`
//! and lets `define_unknown_imports_as_traps` stub the pollable
//! resource (never actually invoked by `elapsed`).
//!
//! # Skip semantics
//!
//! If `sandwich.component.wasm` is not on disk under the wasi-rs
//! sibling checkout (or `WASMCM_SANDWICH_COMPOSED` doesn't point at
//! one), the test skips with an eprintln receipt matching the JVM
//! lane's `assumeTrue` pattern. Skipping is the receipt for
//! "workspace not fully built"; a build tree that carries the fixture
//! must reach the strong-arm assertions.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use wasmcm_cm_host::embedder::{
    EmbedderCallbacks, EmbedderRuntime, ErrorCode, ImportSatisfaction,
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
// wasmcm-codec helpers — mirror the ADR-011 pass-through's wire frame.
// Frame layout: [u32 total_bytes][u32 count][value*]
//   value := [u32 tag][payload]
// Tag 8 (U64) carries an 8-byte LE payload.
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
    /// Provider handle keyed on by `host_call` dispatch. Bound
    /// after `EmbedderRuntime::register_host_provider` mints the
    /// handle for the primitives interface.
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
                    // wasip2:host/primitives.clock-monotonic-now-ns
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
            eprintln!(
                "WASMCM_SANDWICH_SKIP={label} unreadable at {}: {e}",
                path.display()
            );
            None
        }
    }
}

#[test]
fn sandwich_sketch() {
    // ADR-011: the pass-through does not consume a runtime-guest
    // blob. Only the composed sandwich component fixture is required.
    let Some(composed_path) = locate_composed() else {
        eprintln!(
            "WASMCM_SANDWICH_SKIP=sandwich.component.wasm missing — set {ENV_COMPOSED}=/path or \
             build it in the wasi-rs sibling with `just build-sandwich`."
        );
        return;
    };
    let Some(component_bytes) = read_file_or_skip(&composed_path, "sandwich.component.wasm")
    else {
        return;
    };

    let callbacks = Arc::new(SandwichCallbacks::new());
    let mut runtime = EmbedderRuntime::new(callbacks.clone())
        .expect("EmbedderRuntime::new must succeed on the ADR-011 pass-through");

    // Register the two provider slots — same shape as the JVM lane's
    // `HostPrimitivesRouter` + `WasiIoPollProvider`. Function counts
    // mirror the JVM lane exactly (3 for primitives, 0 for poll —
    // poll is a marker interface the guest never dispatches into and
    // the pass-through satisfies via
    // `define_unknown_imports_as_traps`).
    let primitives_provider = runtime
        .register_host_provider("wasip2:host/primitives@0.1.0", 3)
        .expect("register wasip2:host/primitives@0.1.0");
    callbacks.bind_primitives(primitives_provider.handle());

    let poll_provider = runtime
        .register_host_provider("wasi:io/poll@0.2.3", 0)
        .expect("register wasi:io/poll@0.2.3");

    let imports = [
        ImportSatisfaction::new("wasip2:host/primitives@0.1.0", &primitives_provider),
        // poll is 0 funcs so ImportSatisfaction is not strictly
        // required (define_unknown_imports_as_traps handles the
        // pollable resource). Kept for JVM-lane parity.
        ImportSatisfaction::new("wasi:io/poll@0.2.3", &poll_provider),
    ];

    // ADR-011 strong receipt: the pass-through reaches the callback
    // cleanly because wasmtime's native CM handles re-entry. The
    // strong-arm assertion must fire — no more "PHASE2C" or
    // "TASK53_UPSTREAM_BLOCKED" stub receipts.
    match runtime.instantiate(&component_bytes, &imports) {
        Ok(instance) => {
            let arg_frame = encode_single_u64_frame(0);
            match instance.call_export(&mut runtime, "elapsed", &arg_frame) {
                Ok(result_frame) => {
                    let elapsed = decode_single_u64_frame(&result_frame);
                    let calls = callbacks.clock_monotonic_calls();
                    eprintln!(
                        "WASMCM_SANDWICH_OK=elapsed={elapsed} clock_monotonic_calls={calls}"
                    );
                    assert!(
                        elapsed > 0,
                        "ADR-011 pass-through: elapsed must be >0 — wasmtime's native CM \
                         carries the re-entry, so the clock-monotonic host callback fires \
                         and elapsed is a real positive nanosecond count. Got: {elapsed}"
                    );
                    assert!(
                        calls >= 1,
                        "ADR-011 pass-through: clock-monotonic host callback must fire at \
                         least once (JVM lane parity). Got: {calls}"
                    );
                }
                Err(e) => panic!(
                    "sandwich call_export failed at hosts/rust-cm/tests/sandwich.rs — \
                     {code:?}: {msg}",
                    code = e.code,
                    msg = e.message,
                ),
            }
        }
        Err(e) if e.message.contains(wasmcm_cm_host::embedder::TRANSPORT_STUB_TAG) => {
            // Retired sentinel (TASK45_TRANSPORT_STUB) — no
            // pass-through path emits this. Preserved as a
            // regression guard: firing here would mean a future
            // rewrite reintroduced the retired transport-stub arm.
            panic!(
                "REGRESSION: TASK45_TRANSPORT_STUB fired on the ADR-011 pass-through — that \
                 tag belongs to the retired runtime-guest consumer, not the native-CM lane. \
                 Message: {msg}",
                msg = e.message,
            );
        }
        Err(e) if e.code == ErrorCode::UnsatisfiedImport => {
            // A real diagnostic — the fixture imports something we
            // didn't register. Fail loudly.
            panic!(
                "sandwich instantiate failed: fixture imports an interface no provider \
                 registered. Update the ImportSatisfaction list to match. Message: {msg}",
                msg = e.message,
            );
        }
        Err(e) => panic!(
            "sandwich instantiate failed at hosts/rust-cm/tests/sandwich.rs — {code:?}: {msg}",
            code = e.code,
            msg = e.message,
        ),
    }
}
