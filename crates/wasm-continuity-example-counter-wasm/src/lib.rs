//! Browser freeze + restore adapter for the §22 counter demo.
//!
//! Wraps the counter workload plus [`Substrate::restore`] and
//! [`Counter::hydrate`] behind a `wasm-bindgen` surface so a browser
//! page can:
//!
//! * **restore** — ingest a [`ContinuityEnvelope`] byte array (canonical
//!   JSON) produced by any freeze source (the native
//!   `cross_process_freeze` example, this shim's own `freeze` export,
//!   or a future runtime-guest lane) and rebuild the counter state on
//!   the destination side — see [`restore_counter`].
//! * **freeze** — bootstrap a fresh counter inside the browser tab,
//!   run the workload's mutations (`increment`, `value`), and produce
//!   a sealed [`ContinuityEnvelope`] as a `Uint8Array` — see
//!   [`bootstrap_counter`], [`increment_counter`], [`freeze_counter`].
//!
//! Restore was the first browser lane to land (ladder step 3 in
//! [`docs/continuity-demo.md`](../../../../elena-wasm/docs/continuity-demo.md));
//! freeze is the follow-up that closes the loop — the browser page can
//! now be a genuine source of continuity envelopes, not just a
//! destination.
//!
//! # Build
//!
//! ```text
//! wasm-pack build --target web --release \
//!     crates/wasm-continuity-example-counter-wasm
//! ```
//!
//! Produces a `pkg/` directory the elena-wasm continuity-browser
//! example fetches at load time.
//!
//! # Wire contract — restore
//!
//! * **Input** — a `Uint8Array` containing the canonical JSON bytes of a
//!   [`ContinuityEnvelope`] produced by `Substrate::begin_freeze`
//!   (equivalently the `cross_process_freeze` example's output file,
//!   or the shim's own `freeze` export below).
//! * **Output** — see [`RestoredCounter`] for the field-by-field shape.
//!
//! # Wire contract — freeze
//!
//! * `bootstrap(): FrozenCounterHandle` — creates a fresh KV-backed
//!   counter at generation 0, retains it in a thread-local
//!   [`CounterSession`], returns a handle (the workload id) the caller
//!   can display.
//! * `increment(): FrozenCounterHandle` — advances the counter by one
//!   in the current session and returns an updated handle. Errors if
//!   no session is active.
//! * `value(): BigInt` — reads the current committed counter value
//!   without touching the fence.
//! * `freeze(): Uint8Array` — packages the current session into a
//!   sealed envelope, commits the fence, drops the session (the
//!   workload has released authority), and returns the canonical
//!   envelope bytes.
//!
//! The bytes `freeze` returns are byte-identical to a `Uint8Array`
//! produced by the native `cross_process_freeze` example given the
//! same workload id and increment count on the counter's own logical
//! state — a roundtrip through `restore` on either side surfaces the
//! same counter value.
//!
//! # Non-goals
//!
//! * Componentisation — this remains a wasm-bindgen shim, not a Wasm
//!   component. The wasm-cm runtime-guest lane is a separate future
//!   integration.
//! * Effect-carrying freezes — the browser lane's `freeze` export
//!   passes the workload's own [`Counter::snapshot_for_freeze`]
//!   through, so a mid-pending-op freeze does carry effects. The demo
//!   page does not currently exercise the uncertain path.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::Arc;

use serde::Serialize;
use thiserror::Error;

use wasm_continuity::{
    ContinuityEnvelope, Generation, ProfileRegistry, WorkloadId,
};
use wasm_continuity_driver::{Substrate, VecAuditSink};
use wasm_continuity_engine_browser::{BrowserContinuityEngine, EngineError, FreezeInputs};
use wasm_continuity_example_counter::{
    component_identity, Counter, CounterState, IncrementError, IncrementOutcome, SharedKvProfile,
    NAMESPACE,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};

// =====================================================================
// Restore surface — unchanged from the original shim.
// =====================================================================

/// Restore outcome the browser sees. Serialized via `serde-wasm-bindgen`
/// so the caller receives a plain JS object.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredCounter {
    /// The restored counter's committed value.
    pub counter_value: u64,
    /// The generation the destination substrate activated during the
    /// restore. Always `source_generation + 1` on the happy path.
    pub activated_generation: u64,
    /// The `source_generation` stamped into the envelope by the freeze
    /// side — surfaced so the browser page can render the transition
    /// (`gen-N → gen-N+1`) without a second envelope decode.
    pub source_generation: u64,
    /// `true` iff the restored counter carries an in-flight pending op
    /// waiting for reconciliation.
    pub pending: bool,
    /// The workload id string carried through the envelope. Stable
    /// across freeze/restore, useful for the browser page's diagnostic
    /// panel.
    pub workload_id: String,
    /// Human-readable summary of the number of audit events the
    /// destination substrate emitted (destination-side lifecycle
    /// events: `HandoffInitiated`, `DestinationAccepted`,
    /// `ResourceRebound`, `DestinationActivated`).
    pub destination_audit_event_count: usize,
    /// The count of effect reconciliations the substrate ran. Non-zero
    /// only when the source froze mid-pending-op; the demo's canonical
    /// happy-path envelope produces zero.
    pub reconciliation_count: usize,
    /// Envelope schema version — matches
    /// [`wasm_continuity::ENVELOPE_VERSION`] on any envelope this
    /// build understands.
    pub envelope_version: u32,
    /// Component identity carried in the envelope, formatted as
    /// `name@version` for display.
    pub component: String,
}

/// Errors surfaced to JS. Kept as a plain `String` (via `wasm_bindgen`'s
/// standard `Result<T, JsValue>` return convention) so the caller can
/// display or log them without a second Rust round-trip.
fn err_to_js(context: &str, e: impl std::fmt::Display) -> String {
    format!("wasm-continuity restore: {context}: {e}")
}

/// Run the full destination-side restore against `envelope_bytes`, then
/// hydrate a [`Counter`] and return the restored state.
///
/// This is the entry point the browser page calls after fetching the
/// envelope fixture (or after receiving bytes from the shim's own
/// [`freeze_counter`] on the freeze side of the roundtrip).
pub fn restore_counter(envelope_bytes: &[u8]) -> Result<RestoredCounter, String> {
    let envelope: ContinuityEnvelope = serde_json::from_slice(envelope_bytes)
        .map_err(|e| err_to_js("envelope decode", e))?;
    envelope
        .verify_integrity()
        .map_err(|e| err_to_js("envelope integrity", e))?;

    let dest_kv = Arc::new(KvResourceProfile::new());
    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedKvProfile::new(dest_kv.clone())));
    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(registry).with_audit(audit.clone());

    let outcome = substrate
        .restore(&envelope, Generation::zero(), None)
        .map_err(|e| err_to_js("substrate restore", e))?;

    let state: CounterState = serde_json::from_slice(&envelope.body.logical_state.bytes)
        .map_err(|e| err_to_js("counter-state decode", e))?;
    let dest_fence = FenceGuard::new(envelope.body.workload_id, outcome.activated_generation);
    let counter = Counter::hydrate(state, dest_kv, dest_fence);

    Ok(RestoredCounter {
        counter_value: counter.value(),
        activated_generation: outcome.activated_generation.get(),
        source_generation: envelope.body.source_generation.get(),
        pending: counter.pending().is_some(),
        workload_id: envelope.body.workload_id.to_string(),
        destination_audit_event_count: audit.events().len(),
        reconciliation_count: outcome.reconciliations.len(),
        envelope_version: envelope.body.envelope_version,
        component: format!(
            "{}@{}",
            envelope.body.component.name, envelope.body.component.version
        ),
    })
}

// =====================================================================
// Freeze surface — new in ladder step 4.
//
// The session is held behind a `RefCell` in a `thread_local!` so a
// wasm-bindgen call can borrow it mutably without an unsafe cell or
// an outer lock. In a wasm-bindgen module there is only one thread
// (WebAssembly on the main thread — or, if run inside a Worker, still
// exactly one thread per module instance), so `thread_local!` gives
// the right shape.
// =====================================================================

/// Handle returned by [`bootstrap_counter`] and [`increment_counter`]
/// so the caller can display "who am I / where am I" without extra
/// round trips.
///
/// Serialized to JS as `{ workloadId, sourceGeneration, value }` via
/// `serde-wasm-bindgen`; the `Serialize` derive matches
/// [`RestoredCounter`]'s conventions.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenCounterHandle {
    /// The workload id the session was minted with — stable for the
    /// lifetime of the session and stamped into every envelope the
    /// session freezes.
    pub workload_id: String,
    /// The generation the fence is currently at. Increases only across
    /// freeze/restore boundaries, not per-increment.
    pub source_generation: u64,
    /// The counter's current committed value.
    pub value: u64,
    /// `true` iff the counter is carrying an in-flight pending op.
    /// Always `false` on the happy path — the counter workload only
    /// enters pending state under a deliberate KV backend failure
    /// injection, which the browser demo does not exercise.
    pub pending: bool,
}

/// Errors the freeze surface can produce. Kept parallel to
/// [`err_to_js`]'s restore-side shape so a JS caller sees uniformly
/// prefixed messages.
#[derive(Debug, Error)]
enum FreezeShimError {
    #[error("no counter session — call bootstrap() before this operation")]
    NoSession,
    #[error("counter session already bootstrapped — call freeze() first if you want to replace it")]
    AlreadyBootstrapped,
    #[error("counter workload rejected the increment: {0}")]
    Increment(#[from] IncrementError),
    #[error("counter workload increment returned {0:?} — the browser demo does not exercise the uncertain path")]
    IncrementNonHappyPath(IncrementOutcome),
    #[error("substrate engine failed: {0}")]
    Engine(#[from] EngineError),
    #[error("envelope serialize failed: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// Per-tab session holding a live counter plus the engine that will
/// package a freeze against it. Constructed by [`bootstrap_counter`]
/// and consumed by [`freeze_counter`].
struct CounterSession {
    counter: Counter,
    engine: BrowserContinuityEngine,
    /// Kept for diagnostics — the same handle stashed into the
    /// substrate's audit sink, so the freeze-side handle summary can
    /// report `sourceAuditEventCount` alongside the envelope bytes if
    /// a future page needs it.
    #[allow(dead_code)]
    audit: Arc<VecAuditSink>,
}

thread_local! {
    static SESSION: RefCell<Option<CounterSession>> = const { RefCell::new(None) };
}

fn with_session_mut<R>(f: impl FnOnce(&mut CounterSession) -> R) -> Result<R, FreezeShimError> {
    SESSION.with(|cell| {
        let mut guard = cell.borrow_mut();
        let session = guard.as_mut().ok_or(FreezeShimError::NoSession)?;
        Ok(f(session))
    })
}

fn take_session() -> Result<CounterSession, FreezeShimError> {
    SESSION.with(|cell| {
        cell.borrow_mut()
            .take()
            .ok_or(FreezeShimError::NoSession)
    })
}

fn handle_from_session(session: &CounterSession) -> FrozenCounterHandle {
    let generation = match session.engine.fence().state() {
        wasm_continuity_fencing::FenceState::Active { generation } => generation.get(),
        wasm_continuity_fencing::FenceState::Quiescing { since_generation } => {
            since_generation.get()
        }
        wasm_continuity_fencing::FenceState::Fenced { at_generation } => at_generation.get(),
    };
    FrozenCounterHandle {
        workload_id: session.engine.workload_id().to_string(),
        source_generation: generation,
        value: session.counter.value(),
        pending: session.counter.pending().is_some(),
    }
}

/// Bootstrap a fresh KV-backed counter at generation 0 and stash it in
/// the per-tab session. Returns a [`FrozenCounterHandle`] describing
/// the freshly-minted session.
///
/// Idempotency: a bootstrap into an already-populated session is a
/// hard error — the caller is expected to freeze (which drains the
/// session) or reset the module before starting a fresh workload.
pub fn bootstrap_counter() -> Result<FrozenCounterHandle, String> {
    SESSION.with(|cell| {
        if cell.borrow().is_some() {
            return Err(err_to_js(
                "bootstrap",
                FreezeShimError::AlreadyBootstrapped,
            ));
        }
        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::zero());
        let kv = Arc::new(KvResourceProfile::new());
        let counter = Counter::bootstrap(kv.clone(), fence.clone())
            .map_err(|e| err_to_js("bootstrap", e))?;
        let mut registry = ProfileRegistry::new();
        registry.register(Box::new(SharedKvProfile::new(kv.clone())));
        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        let substrate = Arc::new(Substrate::new(registry).with_audit(audit.clone()));
        let engine = BrowserContinuityEngine::new(substrate, fence);
        let session = CounterSession {
            counter,
            engine,
            audit,
        };
        let handle = handle_from_session(&session);
        *cell.borrow_mut() = Some(session);
        Ok(handle)
    })
}

/// Advance the counter by one and return the updated handle. Requires
/// a live session — call [`bootstrap_counter`] first.
pub fn increment_counter() -> Result<FrozenCounterHandle, String> {
    with_session_mut(|session| {
        let outcome = session
            .counter
            .increment()
            .map_err(FreezeShimError::from)?;
        match outcome {
            IncrementOutcome::Committed => Ok(handle_from_session(session)),
            other => Err(FreezeShimError::IncrementNonHappyPath(other)),
        }
    })
    .and_then(|r| r)
    .map_err(|e| err_to_js("increment", e))
}

/// Read the current committed counter value without touching the
/// fence. Useful for UI polling.
pub fn counter_value() -> Result<u64, String> {
    SESSION.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|s| s.counter.value())
            .ok_or_else(|| err_to_js("value", FreezeShimError::NoSession))
    })
}

/// Package the current session into a sealed
/// [`ContinuityEnvelope`], commit the fence, drop the session, and
/// return the canonical envelope bytes.
///
/// After this call the counter session is gone — a subsequent
/// [`increment_counter`] will fail with `no counter session`. The
/// returned bytes are consumable by [`restore_counter`] verbatim.
pub fn freeze_counter() -> Result<Vec<u8>, String> {
    let session = take_session().map_err(|e| err_to_js("freeze", e))?;
    let (logical, effects) = session.counter.snapshot_for_freeze();
    let inputs = FreezeInputs {
        component: component_identity(),
        logical_state: logical,
        resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
        effects,
        reason: Some("browser-freeze".into()),
    };
    session
        .engine
        .freeze_and_seal_bytes(inputs)
        .map_err(|e: EngineError| err_to_js("freeze", FreezeShimError::from(e)))
}

// ---------------------------------------------------------------------
// wasm-bindgen JS surface — only compiled for the wasm32 target so the
// host workspace check does not need the wasm-bindgen crate. Rust
// callers (and the below unit tests) use the plain free functions above.
// ---------------------------------------------------------------------
#[cfg(target_arch = "wasm32")]
mod js {
    use super::{
        bootstrap_counter, counter_value, freeze_counter, increment_counter, restore_counter,
    };
    use js_sys::Uint8Array;
    use wasm_bindgen::prelude::*;

    /// Install the panic hook the first time any JS entry point is
    /// called. `panic=abort` codegen collapses Rust panics into a raw
    /// `unreachable` at the wasm-function boundary; the hook fires
    /// before that trap and prints the panic payload through
    /// `console.error` so a browser stack trace shows what actually
    /// panicked instead of just "RuntimeError: unreachable". Cheap;
    /// idempotent — `set_once` no-ops after the first install.
    fn install_panic_hook() {
        console_error_panic_hook::set_once();
    }

    /// JS entry point for restore. `envelope_bytes` is any `Uint8Array`
    /// containing the canonical JSON envelope; on success returns the
    /// restored counter as a plain JS object (see [`RestoredCounter`]);
    /// on failure throws a `String`-valued error.
    #[wasm_bindgen(js_name = restore)]
    pub fn restore(envelope_bytes: &[u8]) -> Result<JsValue, JsValue> {
        let restored = restore_counter(envelope_bytes).map_err(|e| JsValue::from_str(&e))?;
        serde_wasm_bindgen::to_value(&restored)
            .map_err(|e| JsValue::from_str(&format!("wasm-continuity restore: to_value: {e}")))
    }

    /// JS entry point for bootstrap. Returns a plain JS object with
    /// `{ workloadId, sourceGeneration, value, pending }`.
    #[wasm_bindgen(js_name = bootstrap)]
    pub fn bootstrap() -> Result<JsValue, JsValue> {
        install_panic_hook();
        let handle = bootstrap_counter().map_err(|e| JsValue::from_str(&e))?;
        serde_wasm_bindgen::to_value(&handle)
            .map_err(|e| JsValue::from_str(&format!("wasm-continuity bootstrap: to_value: {e}")))
    }

    /// JS entry point for increment. Returns an updated
    /// `FrozenCounterHandle`.
    #[wasm_bindgen(js_name = increment)]
    pub fn increment() -> Result<JsValue, JsValue> {
        let handle = increment_counter().map_err(|e| JsValue::from_str(&e))?;
        serde_wasm_bindgen::to_value(&handle)
            .map_err(|e| JsValue::from_str(&format!("wasm-continuity increment: to_value: {e}")))
    }

    /// JS entry point for the current counter value. Returns a
    /// `BigInt` (serde-wasm-bindgen encoding of `u64`).
    #[wasm_bindgen(js_name = value)]
    pub fn value() -> Result<JsValue, JsValue> {
        let v = counter_value().map_err(|e| JsValue::from_str(&e))?;
        Ok(serde_wasm_bindgen::to_value(&v)
            .map_err(|e| JsValue::from_str(&format!("wasm-continuity value: to_value: {e}")))?)
    }

    /// JS entry point for freeze. Returns a `Uint8Array` containing
    /// the canonical envelope bytes; on failure throws a
    /// `String`-valued error. Drops the current counter session on
    /// success — the workload has released authority.
    #[wasm_bindgen(js_name = freeze)]
    pub fn freeze() -> Result<Uint8Array, JsValue> {
        let bytes = freeze_counter().map_err(|e| JsValue::from_str(&e))?;
        Ok(Uint8Array::from(&bytes[..]))
    }
}

#[cfg(test)]
mod tests {
    //! Host-side coverage. The wasm-bindgen surface is exercised
    //! end-to-end from the elena-wasm browser example via Playwright;
    //! here we prove:
    //!
    //! * the pure-Rust `restore_counter` returns the same values a
    //!   native `cross_process_restore` would (kept from the original
    //!   shim),
    //! * a browser freeze — `bootstrap` → `increment` × N →
    //!   `freeze` — produces an envelope whose bytes restore to the
    //!   same counter state (the new roundtrip guarantee).
    //!
    //! Tests run serially against the module-level `thread_local!`
    //! session because each `#[test]` runs in its own thread — the
    //! session is per-thread, so no cross-test interference.
    use super::*;
    use wasm_continuity::{EnvelopeBody, LogicalEncoding, LogicalState, WorkloadId};

    #[test]
    fn round_trips_a_seven_counter_envelope() {
        // Build a canonical envelope that mirrors what
        // `cross_process_freeze -- 7` produces.
        let workload_id = WorkloadId::new();
        let logical_bytes = serde_json::to_vec(&CounterState {
            value: 7,
            pending: None,
        })
        .unwrap();
        let envelope = EnvelopeBody::new(
            workload_id,
            Generation::new(0),
            component_identity(),
            LogicalState::new(LogicalEncoding::Json, logical_bytes),
        )
        .seal()
        .expect("seal envelope");
        let bytes = serde_json::to_vec(&envelope).unwrap();

        let restored = restore_counter(&bytes).expect("restore");
        assert_eq!(restored.counter_value, 7);
        assert_eq!(restored.source_generation, 0);
        assert_eq!(restored.activated_generation, 1);
        assert!(!restored.pending);
        assert_eq!(restored.workload_id, workload_id.to_string());
        assert_eq!(restored.reconciliation_count, 0);
        assert_eq!(
            restored.envelope_version,
            wasm_continuity::ENVELOPE_VERSION
        );
        assert_eq!(restored.component, "kv-counter@0.1.0");
    }

    #[test]
    fn rejects_a_tampered_envelope() {
        let workload_id = WorkloadId::new();
        let logical_bytes = serde_json::to_vec(&CounterState {
            value: 3,
            pending: None,
        })
        .unwrap();
        let mut envelope = EnvelopeBody::new(
            workload_id,
            Generation::new(0),
            component_identity(),
            LogicalState::new(LogicalEncoding::Json, logical_bytes),
        )
        .seal()
        .unwrap();
        // Mutate the sealed body after sealing — integrity must fail.
        envelope.body.logical_state.bytes = serde_json::to_vec(&CounterState {
            value: 999,
            pending: None,
        })
        .unwrap();

        let bytes = serde_json::to_vec(&envelope).unwrap();
        let err = restore_counter(&bytes).unwrap_err();
        assert!(
            err.contains("integrity"),
            "expected an integrity failure; got: {err}"
        );
    }

    /// The full roundtrip the task asks for: freeze in the browser
    /// (the pure-Rust equivalent of the wasm-bindgen `freeze` export),
    /// restore in the browser (via `restore_counter`), and observe
    /// that the value survived.
    #[test]
    fn browser_freeze_restore_roundtrip_preserves_the_counter() {
        // Fresh session — each `#[test]` runs on its own thread so the
        // `thread_local!` session starts empty.
        let boot = bootstrap_counter().expect("bootstrap");
        assert_eq!(boot.value, 0);
        assert!(!boot.pending);

        for expected in 1..=5u64 {
            let handle = increment_counter().expect("increment");
            assert_eq!(handle.value, expected);
            assert!(!handle.pending);
            assert_eq!(handle.workload_id, boot.workload_id);
        }

        assert_eq!(counter_value().unwrap(), 5);

        let envelope_bytes = freeze_counter().expect("freeze");
        assert!(!envelope_bytes.is_empty());

        // Session drained — increment must now fail.
        assert!(increment_counter().is_err());
        assert!(counter_value().is_err());

        // Restore the same bytes and check the counter came back
        // with the same value + workload id.
        let restored = restore_counter(&envelope_bytes).expect("restore");
        assert_eq!(restored.counter_value, 5);
        assert_eq!(restored.workload_id, boot.workload_id);
        assert_eq!(restored.source_generation, 0);
        assert_eq!(restored.activated_generation, 1);
        assert!(!restored.pending);
        assert_eq!(restored.component, "kv-counter@0.1.0");
    }

    /// A second bootstrap without an intervening freeze must be
    /// refused — the shim's single-session invariant.
    #[test]
    fn double_bootstrap_without_freeze_is_rejected() {
        let _ = bootstrap_counter().expect("first bootstrap");
        let err = bootstrap_counter().unwrap_err();
        assert!(
            err.contains("already bootstrapped"),
            "expected already-bootstrapped error; got: {err}"
        );
        // Drain the session so this test does not leak into a
        // hypothetical parallel run on the same thread.
        let _ = freeze_counter().expect("drain");
    }
}
