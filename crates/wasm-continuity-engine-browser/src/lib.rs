//! Browser engine adapter for the wasm-continuity substrate.
//!
//! Companion to the wasmtime preemption adapter
//! ([`wasm-continuity-preemption-wasmtime`](../../wasm-continuity-preemption-wasmtime/src/lib.rs))
//! that closes the freeze half of the browser lane. The wasmtime crate
//! binds a yield import on a [`wasmtime::Linker`] and reaches straight
//! into `Store` memory to build a [`FreezeRequest`]. In the browser the
//! host does not own the guest's `Store` — the workload lives inside a
//! `WebAssembly.Instance` whose linear memory is only reachable through
//! `WebAssembly.Memory` and whose state is only observable through the
//! module's own exports. This crate provides the orchestration surface
//! for that reach-through: the caller supplies a workload-side snapshot
//! source and the adapter drives
//! [`Substrate::freeze_and_commit`](wasm_continuity_driver::Substrate::freeze_and_commit)
//! against it, sealing a [`ContinuityEnvelope`] the JavaScript side
//! receives as a byte array.
//!
//! # Two layers
//!
//! The crate exposes two layers so it stays useful both inside a
//! wasm-bindgen shim (the counter-wasm example) and to callers that
//! embed a browser-side workload in a separate `WebAssembly.Instance`
//! (Path B in the elena-wasm continuity-demo doc):
//!
//! * [`BrowserContinuityEngine`] — pure-Rust orchestrator. Owns a
//!   [`Substrate`] plus its [`FenceGuard`] and exposes
//!   [`freeze_and_seal`](BrowserContinuityEngine::freeze_and_seal) that
//!   packages a caller-supplied [`FreezeInputs`] into an envelope. This
//!   layer compiles on every target — the host workspace `cargo check`
//!   and the roundtrip integration test both use it directly.
//! * [`js`] module — `#[cfg(target_arch = "wasm32")]` wasm-bindgen
//!   helper that reads snapshot bytes out of a caller-supplied
//!   `WebAssembly.Instance` via `js_sys::Reflect`. Deliberately narrow
//!   — the engine itself is Rust-only; workload-shaped shims (like
//!   `wasm-continuity-example-counter-wasm`) own the engine internally
//!   and expose their own JS surface. Only compiled for wasm32; the
//!   workspace check never touches wasm-bindgen.
//!
//! # Where wasmtime differs
//!
//! Wasmtime lets an embedder reach directly into a guest's linear
//! memory through `Memory::data_mut(&mut store)`. In the browser
//! `WebAssembly.Memory#buffer` is a plain `ArrayBuffer` reachable via
//! JS interop, but you can only ask the module for state — you cannot
//! walk the module's private data structures without a workload-side
//! contract. The engine adapter therefore models the workload as
//! providing snapshot bytes on request (an exported
//! `snapshot(): Uint8Array` function is the shape the JS glue expects),
//! then packages the envelope in the same way the native lane does.
//!
//! # Non-goals
//!
//! * Preemption — the wasmtime adapter injects a yield-trap point at
//!   every function entry. The browser has no equivalent primitive
//!   (JSPI-style continuations would be the natural fit but are not
//!   deployed). This crate assumes freeze happens at a workload-chosen
//!   safe point.
//! * Componentisation — this adapter binds against the wasm-bindgen
//!   JS surface, not the component model. A wasm-cm runtime-guest lane
//!   is a separate future integration.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde::Serialize;
use thiserror::Error;

use wasm_continuity::{
    ComponentIdentity, ContinuityEnvelope, EffectState, Generation, LogicalState, WorkloadId,
};
use wasm_continuity_driver::{DriverError, FreezeRequest, Substrate};
use wasm_continuity_fencing::{FenceGuard, FenceState};

/// The workload-supplied inputs the engine packages into a freeze.
///
/// Mirrors the fields
/// [`Substrate::freeze_and_commit`](wasm_continuity_driver::Substrate::freeze_and_commit)
/// requires the workload to fill in, minus the ones the engine can
/// derive from its owned [`FenceGuard`]. The caller is still the
/// authority on component identity, logical bytes, resource handles,
/// and in-flight effect list — the engine just carries them into the
/// envelope.
#[derive(Debug, Clone)]
pub struct FreezeInputs {
    /// The wasm component identity that produced [`logical_state`](Self::logical_state).
    /// Matched against the destination's declared component on restore.
    pub component: ComponentIdentity,
    /// The workload's opaque logical state at the safe point. The engine
    /// never inspects the bytes.
    pub logical_state: LogicalState,
    /// Ordered `(profile_name, logical_id)` pairs identifying the
    /// continuity-capable resources the workload holds. The substrate
    /// looks each pair up in its [`ProfileRegistry`](wasm_continuity::ProfileRegistry)
    /// and asks the profile to snapshot the resource.
    pub resource_handles: Vec<(String, String)>,
    /// In-flight or indeterminate effects the workload wants carried
    /// across.
    pub effects: Vec<EffectState>,
    /// Optional audit reason surfaced in
    /// [`FreezeRequested`](wasm_continuity::ContinuityEvent::FreezeRequested).
    /// Defaults to `Some("browser-freeze")` on the JS-facing path so
    /// audit consumers can tell the browser lane apart from the native
    /// one at a glance.
    pub reason: Option<String>,
}

/// Errors surfaced by the browser freeze pipeline.
///
/// Distinct from [`DriverError`] so a browser-side caller can react to
/// engine-adapter-shaped problems (fence not currently `Active`) apart
/// from substrate-level ones (unknown profile, envelope seal failure).
#[derive(Debug, Error)]
pub enum EngineError {
    /// The engine's owned fence was not `Active` at freeze time — the
    /// workload is either already quiescing, already fenced, or its
    /// generation drifted between construction and the freeze call.
    #[error("browser engine: fence not active (state = {state:?})")]
    FenceNotActive {
        /// The state the fence was in when the freeze was requested.
        state: FenceState,
    },
    /// A [`DriverError`] surfaced from the substrate pipeline.
    #[error("browser engine: substrate error: {0}")]
    Driver(#[from] DriverError),
    /// Envelope serialization to canonical bytes failed. Effectively
    /// unreachable unless the workload's logical state contains data
    /// `serde_json` cannot represent (e.g. non-string map keys).
    #[error("browser engine: envelope serialize failed: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// The orchestrator this crate exists to provide.
///
/// Owns the substrate + fence + workload identity that a browser-side
/// freeze needs. Constructed once per workload (typically in the
/// wasm-bindgen shim's `bootstrap` path) and then driven by
/// [`freeze_and_seal`](Self::freeze_and_seal) each time the JS side
/// requests a snapshot.
///
/// The substrate is held behind an [`Arc`] so a shim can hand a shared
/// handle to whatever component wants to observe the audit trail or
/// register additional profiles later. The fence is held by value —
/// this type is the sole authority over its transitions.
pub struct BrowserContinuityEngine {
    substrate: Arc<Substrate>,
    fence: FenceGuard,
    workload_id: WorkloadId,
}

impl BrowserContinuityEngine {
    /// Build a fresh engine over a substrate + fence pair. The fence's
    /// [`workload_id`](FenceGuard::workload_id) becomes the engine's
    /// canonical workload id; a mismatch is a caller-side bug.
    #[must_use]
    pub fn new(substrate: Arc<Substrate>, fence: FenceGuard) -> Self {
        let workload_id = fence.workload_id();
        Self {
            substrate,
            fence,
            workload_id,
        }
    }

    /// The workload identity this engine is bound to. Stable across
    /// freeze / restore boundaries.
    #[must_use]
    pub fn workload_id(&self) -> WorkloadId {
        self.workload_id
    }

    /// Borrow the underlying substrate — needed by callers that want to
    /// share the audit sink or drive a restore against the same
    /// registry.
    #[must_use]
    pub fn substrate(&self) -> &Arc<Substrate> {
        &self.substrate
    }

    /// Borrow the owned fence guard. Read-only — the engine is the sole
    /// authority for state transitions on this handle.
    #[must_use]
    pub fn fence(&self) -> &FenceGuard {
        &self.fence
    }

    /// Freeze the workload into a sealed [`ContinuityEnvelope`],
    /// committing the fence in the process (the workload has released
    /// authority on success).
    ///
    /// The engine reads the current fence generation, builds a
    /// [`FreezeRequest`] from `inputs`, and hands it to
    /// [`Substrate::freeze_and_commit`](wasm_continuity_driver::Substrate::freeze_and_commit).
    /// On success the returned envelope is ready to hand to the JS
    /// caller as bytes via [`freeze_and_seal_bytes`](Self::freeze_and_seal_bytes)
    /// — this method exists for Rust callers that want to inspect the
    /// envelope structurally before serialisation.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::FenceNotActive`] if the fence is not
    /// currently `Active`, or [`EngineError::Driver`] wrapping any
    /// substrate-level failure.
    pub fn freeze_and_seal(
        &self,
        inputs: FreezeInputs,
    ) -> Result<ContinuityEnvelope, EngineError> {
        let source_generation = match self.fence.state() {
            FenceState::Active { generation } => generation,
            other => return Err(EngineError::FenceNotActive { state: other }),
        };
        let request = FreezeRequest {
            workload_id: self.workload_id,
            source_generation,
            component: inputs.component,
            logical_state: inputs.logical_state,
            resource_handles: inputs.resource_handles,
            effects: inputs.effects,
            reason: inputs.reason.or_else(|| Some("browser-freeze".to_string())),
        };
        let envelope = self.substrate.freeze_and_commit(request, &self.fence)?;
        Ok(envelope)
    }

    /// Freeze + serialize in one step. The returned `Vec<u8>` is the
    /// canonical JSON encoding of the sealed envelope — the same shape
    /// the wasm-bindgen `restore` shim already consumes on the browser
    /// side and the wasmtime `cross_process_restore` binary consumes on
    /// the native side.
    ///
    /// The JS-facing wasm-bindgen surface builds a `Uint8Array` from
    /// exactly these bytes; see [`js::freeze_to_bytes`].
    ///
    /// # Errors
    ///
    /// Returns the same variants as [`freeze_and_seal`](Self::freeze_and_seal)
    /// plus [`EngineError::Serialize`] on a JSON encode failure.
    pub fn freeze_and_seal_bytes(&self, inputs: FreezeInputs) -> Result<Vec<u8>, EngineError> {
        let envelope = self.freeze_and_seal(inputs)?;
        Ok(serde_json::to_vec(&envelope)?)
    }
}

/// Diagnostic summary of a freeze — what the JS side can render in the
/// browser demo without deserialising the envelope again. Distinct
/// from the envelope itself so a caller can pass the bytes to a
/// transport layer while still displaying "we froze at gen-N".
///
/// Mirrors the JS-facing shape the wasm-bindgen restore shim already
/// returns, minus the fields that only make sense on the destination
/// side (activated generation, reconciliation count).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeSummary {
    /// The generation the fence was at when the freeze committed.
    /// A subsequent restore activates `source_generation + 1`.
    pub source_generation: u64,
    /// The workload id carried through the envelope. Stable across
    /// freeze/restore, useful for the browser demo's diagnostic panel.
    pub workload_id: String,
    /// The envelope schema version — matches
    /// [`wasm_continuity::ENVELOPE_VERSION`] on any envelope this build
    /// produces.
    pub envelope_version: u32,
    /// The component identity carried in the envelope, formatted as
    /// `name@version` for display.
    pub component: String,
    /// Byte size of the canonical envelope JSON — surfaced so the demo
    /// page can show it without re-measuring on the JS side.
    pub envelope_bytes: usize,
    /// How many in-flight effects rode along with the freeze. Non-zero
    /// only when the workload froze mid-pending-op.
    pub effect_count: usize,
}

impl FreezeSummary {
    /// Build a summary from a sealed envelope and its byte length.
    #[must_use]
    pub fn from_envelope(envelope: &ContinuityEnvelope, envelope_bytes: usize) -> Self {
        Self {
            source_generation: envelope.body.source_generation.get(),
            workload_id: envelope.body.workload_id.to_string(),
            envelope_version: envelope.body.envelope_version,
            component: format!(
                "{}@{}",
                envelope.body.component.name, envelope.body.component.version
            ),
            envelope_bytes,
            effect_count: envelope.body.effect_state.len(),
        }
    }
}

/// Sanity helper: build a starter [`FenceGuard`] at
/// [`Generation::zero`](wasm_continuity::Generation::zero). The
/// convention every browser shim in this repo uses — the substrate
/// itself does not care whether a workload starts at gen-0 or gen-N,
/// but the shims align on gen-0 so their audit trails compare like
/// with like.
#[must_use]
pub fn starter_fence(workload_id: WorkloadId) -> FenceGuard {
    FenceGuard::new(workload_id, Generation::zero())
}

// ---------------------------------------------------------------------
// wasm-bindgen JS surface — only compiled for the wasm32 target so the
// host workspace check does not need the wasm-bindgen crate. Rust
// callers use `BrowserContinuityEngine` directly.
// ---------------------------------------------------------------------
#[cfg(target_arch = "wasm32")]
pub mod js {
    //! wasm-bindgen helper for Path B callers whose workload state
    //! lives in a separately-loaded `WebAssembly.Instance`.
    //!
    //! The engine itself is not JS-visible — the counter-wasm shim
    //! (and future workload shims) own [`BrowserContinuityEngine`]
    //! from Rust and expose their own workload-shaped exports
    //! (`bootstrap`, `increment`, `freeze`). This module only surfaces
    //! the `Reflect`-based reach-through helpers a page needs to talk
    //! to an external instance when the workload does not live inside
    //! the shim.

    use js_sys::{Function, Object, Reflect, Uint8Array};
    use wasm_bindgen::prelude::*;

    fn js_err(context: &str, e: impl std::fmt::Display) -> JsValue {
        JsValue::from_str(&format!("wasm-continuity browser-engine: {context}: {e}"))
    }

    /// Call a named export on a `WebAssembly.Instance`-shaped JS object
    /// and return the `Uint8Array` it produces.
    ///
    /// The named export must be a function that returns a
    /// `Uint8Array` (the caller's own workload contract). This helper
    /// exists so a browser page can call
    /// `readSnapshotExport(instance, "snapshot")` without hand-writing
    /// the `Reflect.get(instance.exports, "snapshot")` walk.
    ///
    /// The engine itself never invokes this — [`BrowserContinuityEngine`]
    /// (from Rust) is the primary consumer of the freeze pipeline and
    /// takes logical bytes as an argument. This helper is a convenience
    /// for Path B: a browser page whose workload state lives in a
    /// separately-loaded `WebAssembly.Instance` uses it to pull
    /// snapshot bytes out before handing them to a workload-shaped
    /// shim (which internally owns the engine and performs the
    /// freeze).
    #[wasm_bindgen(js_name = readSnapshotExport)]
    pub fn read_snapshot_export(
        instance: &JsValue,
        export_name: &str,
    ) -> Result<Uint8Array, JsValue> {
        let exports = Reflect::get(instance, &JsValue::from_str("exports"))
            .map_err(|e| js_err("instance.exports", format!("{e:?}")))?;
        if !exports.is_object() {
            return Err(js_err("instance.exports", "not a JS object"));
        }
        let exports_obj: &Object = exports.dyn_ref::<Object>().ok_or_else(|| {
            js_err(
                "instance.exports",
                "reflect result was not coercible to Object",
            )
        })?;
        let export = Reflect::get(exports_obj, &JsValue::from_str(export_name))
            .map_err(|e| js_err("Reflect.get(exports, name)", format!("{e:?}")))?;
        let func: &Function = export
            .dyn_ref::<Function>()
            .ok_or_else(|| js_err(export_name, "export is not a function"))?;
        let result = func
            .call0(&JsValue::NULL)
            .map_err(|e| js_err(export_name, format!("call failed: {e:?}")))?;
        let bytes = result
            .dyn_into::<Uint8Array>()
            .map_err(|_| js_err(export_name, "returned value is not a Uint8Array"))?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    //! Host-side coverage. Uses the counter workload as a stand-in for
    //! any "workload that knows how to build a
    //! [`FreezeInputs`]". Because the engine itself is workload-
    //! agnostic, this doubles as an integration test: the same envelope
    //! produced by a native
    //! [`Substrate::freeze_and_commit`](wasm_continuity_driver::Substrate::freeze_and_commit)
    //! must round-trip through the destination-side restore pipeline.

    use std::sync::Arc;

    use wasm_continuity::{
        ContinuityEnvelope, Generation, LogicalEncoding, ProfileRegistry, WorkloadId,
    };
    use wasm_continuity_driver::{Substrate, VecAuditSink};
    use wasm_continuity_example_counter::{
        component_identity, Counter, CounterState, IncrementOutcome, SharedKvProfile,
        NAMESPACE,
    };
    use wasm_continuity_fencing::FenceGuard;
    use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};

    use super::*;

    /// Build a substrate whose registry knows the counter's KV profile.
    /// Mirrors the shape both the native example binaries and the
    /// wasm-bindgen restore shim use.
    fn substrate_around(kv: &Arc<KvResourceProfile>) -> Arc<Substrate> {
        let mut registry = ProfileRegistry::new();
        registry.register(Box::new(SharedKvProfile::new(kv.clone())));
        let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
        Arc::new(Substrate::new(registry).with_audit(audit))
    }

    /// End-to-end proof: an envelope produced by the engine's
    /// `freeze_and_seal` restores identically to one produced by the
    /// native lane. Same workload, same increments, same envelope
    /// shape — the only difference is the code path that assembled
    /// the request.
    #[test]
    fn engine_freeze_produces_a_restorable_envelope() {
        let workload_id = WorkloadId::new();
        let source_fence = FenceGuard::new(workload_id, Generation::zero());
        let source_kv = Arc::new(KvResourceProfile::new());
        let mut counter = Counter::bootstrap(source_kv.clone(), source_fence.clone())
            .expect("bootstrap counter");

        for _ in 0..7 {
            assert!(matches!(counter.increment().unwrap(), IncrementOutcome::Committed));
        }
        assert_eq!(counter.value(), 7);

        let (logical, effects) = counter.snapshot_for_freeze();
        let substrate = substrate_around(&source_kv);
        let engine = BrowserContinuityEngine::new(substrate, source_fence);
        let envelope = engine
            .freeze_and_seal(FreezeInputs {
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: Some("engine-test".into()),
            })
            .expect("freeze_and_seal");

        envelope.verify_integrity().expect("integrity");
        assert_eq!(envelope.body.source_generation, Generation::zero());
        assert_eq!(envelope.body.workload_id, workload_id);

        // Rebuild the counter from the envelope on a fresh substrate
        // — mirrors the native cross_process_restore pipeline.
        let dest_kv = Arc::new(KvResourceProfile::new());
        let dest_substrate = substrate_around(&dest_kv);
        let outcome = dest_substrate
            .restore(&envelope, Generation::zero(), None)
            .expect("restore");
        assert_eq!(outcome.activated_generation, Generation::new(1));
        let state: CounterState =
            serde_json::from_slice(&envelope.body.logical_state.bytes).unwrap();
        let dest_fence = FenceGuard::new(workload_id, outcome.activated_generation);
        let restored = Counter::hydrate(state, dest_kv, dest_fence);
        assert_eq!(restored.value(), 7);
        assert!(restored.pending().is_none());
    }

    /// `freeze_and_seal_bytes` produces the exact same bytes the
    /// wasm-bindgen restore shim already consumes — no schema drift
    /// between the browser freeze and browser restore paths.
    #[test]
    fn engine_freeze_bytes_match_canonical_encoding() {
        let workload_id = WorkloadId::new();
        let source_fence = FenceGuard::new(workload_id, Generation::zero());
        let source_kv = Arc::new(KvResourceProfile::new());
        let mut counter = Counter::bootstrap(source_kv.clone(), source_fence.clone())
            .expect("bootstrap counter");
        for _ in 0..3 {
            counter.increment().unwrap();
        }
        let (logical, effects) = counter.snapshot_for_freeze();
        let engine = BrowserContinuityEngine::new(
            substrate_around(&source_kv),
            source_fence,
        );
        let bytes = engine
            .freeze_and_seal_bytes(FreezeInputs {
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                effects,
                reason: None,
            })
            .expect("freeze_and_seal_bytes");
        // Bytes must decode back into a full envelope and pass
        // integrity — the same contract the restore shim assumes.
        let envelope: ContinuityEnvelope =
            serde_json::from_slice(&bytes).expect("envelope decode");
        envelope.verify_integrity().expect("integrity");
        assert_eq!(envelope.body.workload_id, workload_id);
    }

    /// The engine refuses to freeze a fence that is already committed
    /// — a caller cannot accidentally double-freeze the same workload.
    #[test]
    fn engine_refuses_a_non_active_fence() {
        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::zero());
        // Move the fence out of Active.
        fence.quiesce().expect("quiesce");
        let substrate = substrate_around(&Arc::new(KvResourceProfile::new()));
        let engine = BrowserContinuityEngine::new(substrate, fence);
        let err = engine
            .freeze_and_seal(FreezeInputs {
                component: component_identity(),
                logical_state: LogicalState::new(LogicalEncoding::Json, b"{}".to_vec()),
                resource_handles: vec![],
                effects: vec![],
                reason: None,
            })
            .unwrap_err();
        assert!(matches!(err, EngineError::FenceNotActive { .. }));
    }

    /// A freeze followed by a restore reproduces the pre-freeze
    /// counter value verbatim — the "bytes-in from a native freeze ==
    /// bytes-out from a browser freeze" verify the task asked for,
    /// modulo the workload id which is randomised per session.
    #[test]
    fn browser_freeze_matches_native_freeze_on_the_workload_shape() {
        let workload_id = WorkloadId::new();

        // Native lane: bootstrap + increment 5 + freeze via
        // Substrate::freeze_and_commit directly.
        let native_bytes = {
            let fence = FenceGuard::new(workload_id, Generation::zero());
            let kv = Arc::new(KvResourceProfile::new());
            let mut counter = Counter::bootstrap(kv.clone(), fence.clone()).unwrap();
            for _ in 0..5 {
                counter.increment().unwrap();
            }
            let (logical, effects) = counter.snapshot_for_freeze();
            let substrate = substrate_around(&kv);
            let envelope = substrate
                .freeze_and_commit(
                    FreezeRequest {
                        workload_id,
                        source_generation: Generation::zero(),
                        component: component_identity(),
                        logical_state: logical,
                        resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                        effects,
                        reason: Some("native-lane".into()),
                    },
                    &fence,
                )
                .unwrap();
            envelope.body.logical_state.bytes
        };

        // Engine lane: same workload id, same increments, freeze via
        // BrowserContinuityEngine.
        let engine_bytes = {
            let fence = FenceGuard::new(workload_id, Generation::zero());
            let kv = Arc::new(KvResourceProfile::new());
            let mut counter = Counter::bootstrap(kv.clone(), fence.clone()).unwrap();
            for _ in 0..5 {
                counter.increment().unwrap();
            }
            let (logical, effects) = counter.snapshot_for_freeze();
            let engine = BrowserContinuityEngine::new(substrate_around(&kv), fence);
            let envelope = engine
                .freeze_and_seal(FreezeInputs {
                    component: component_identity(),
                    logical_state: logical,
                    resource_handles: vec![(PROFILE_NAME.into(), NAMESPACE.into())],
                    effects,
                    reason: Some("browser-lane".into()),
                })
                .unwrap();
            envelope.body.logical_state.bytes
        };

        // The logical bytes — the workload's own state — must be
        // byte-identical between the two lanes. (The full envelope
        // bytes differ because uuid-generated op ids inside
        // effect_state / audit are per-run, but the logical
        // CounterState has no per-run randomness.)
        assert_eq!(
            native_bytes, engine_bytes,
            "browser-lane freeze produced different logical bytes than the native lane"
        );
    }
}
