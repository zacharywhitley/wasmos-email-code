//! Browser restore adapter for the §22 counter demo.
//!
//! Wraps [`Substrate::restore`] and [`Counter::hydrate`] behind a
//! `wasm-bindgen` surface so a browser page can consume a
//! [`ContinuityEnvelope`] byte array (canonical JSON) produced by the
//! native `cross_process_freeze` example and rebuild the counter state
//! on the destination side. Complements the two native examples that
//! ship the freeze half of the demo — see
//! [docs/continuity-demo.md](../../../docs/continuity-demo.md) — and
//! closes ladder step 3 (wasmtime → browser restore) with the smallest
//! browser-facing footprint: no wasm-cm runtime-guest, no wit-bindgen
//! scaffolding, one JS-visible function.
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
//! # Wire contract
//!
//! * **Input** — a `Uint8Array` containing the canonical JSON bytes of a
//!   [`ContinuityEnvelope`] produced by `Substrate::begin_freeze`
//!   (equivalently the `cross_process_freeze` example's output file).
//! * **Output** — a JS object with three fields:
//!   * `counterValue` — the restored [`Counter::value`] as a `BigInt`
//!     (the counter's canonical Rust type is `u64`).
//!   * `activatedGeneration` — the [`Generation::get`] value the restore
//!     activated on the destination substrate, as a `BigInt`.
//!   * `sourceGeneration` — the [`Generation::get`] value stamped into
//!     the envelope on the source side, as a `BigInt`. Present so the
//!     browser demo can display "source was gen-N, destination
//!     activated gen-N+1" without a second envelope decode.
//!   * `pending` — a boolean flagging whether the restored counter
//!     carries an in-flight pending op that will need reconciliation.
//!
//! # Non-goals
//!
//! * Freeze in the browser — the source-side freeze is Phase 3 work;
//!   this crate is restore-only. `Counter::increment` and
//!   `Counter::bootstrap` both call `Uuid::new_v4`, which would exercise
//!   the getrandom `wasm_js` path — that link is wired up (see
//!   `Cargo.toml`) but the restore path never reaches it.
//! * Componentisation — this is a wasm-bindgen shim, not a Wasm
//!   component. The wasm-cm runtime-guest lane is a separate future
//!   integration.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde::Serialize;

use wasm_continuity::{ContinuityEnvelope, Generation, ProfileRegistry};
use wasm_continuity_driver::{Substrate, VecAuditSink};
use wasm_continuity_example_counter::{Counter, CounterState, SharedKvProfile};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_kv::KvResourceProfile;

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
/// envelope fixture.
///
/// # Wire steps
///
/// 1. Decode `envelope_bytes` as canonical-JSON `ContinuityEnvelope`.
/// 2. Verify the envelope's blake3 integrity digest.
/// 3. Build a fresh [`Substrate`] with a single [`KvResourceProfile`]
///    registered and drive [`Substrate::restore`] against it.
/// 4. Decode the transported [`CounterState`] and [`Counter::hydrate`]
///    it against the destination's KV handle + a fresh
///    [`FenceGuard`] pinned to the activated generation.
/// 5. Assemble a [`RestoredCounter`] for the JS caller.
///
/// Panics never — every fallible step surfaces as `Err(String)`.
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

// ---------------------------------------------------------------------
// wasm-bindgen JS surface — only compiled for the wasm32 target so the
// host workspace check does not need the wasm-bindgen crate. Rust
// callers (and the below `restore_counter` unit test) use the plain
// `restore_counter` free function above.
// ---------------------------------------------------------------------
#[cfg(target_arch = "wasm32")]
mod js {
    use super::restore_counter;
    use wasm_bindgen::prelude::*;

    /// JS entry point. `envelope_bytes` is any `Uint8Array` containing
    /// the canonical JSON envelope; on success returns the restored
    /// counter as a plain JS object (see the module doc for the field
    /// shape); on failure throws a `String`-valued error.
    #[wasm_bindgen(js_name = restore)]
    pub fn restore(envelope_bytes: &[u8]) -> Result<JsValue, JsValue> {
        let restored = restore_counter(envelope_bytes).map_err(|e| JsValue::from_str(&e))?;
        serde_wasm_bindgen::to_value(&restored)
            .map_err(|e| JsValue::from_str(&format!("wasm-continuity restore: to_value: {e}")))
    }
}

#[cfg(test)]
mod tests {
    //! Host-side coverage. The wasm-bindgen surface is exercised
    //! end-to-end from the elena-wasm browser example via Playwright;
    //! here we only prove the pure-Rust `restore_counter` returns the
    //! same values a native `cross_process_restore` would, so a break
    //! surfaces in `cargo test` without needing a browser.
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
            wasm_continuity_example_counter::component_identity(),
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
            wasm_continuity_example_counter::component_identity(),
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
}
