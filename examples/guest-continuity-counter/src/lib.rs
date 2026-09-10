//! Continuity-capable counter workload — WebAssembly component.
//!
//! Mirrors `wasm-continuity-example-counter` in the sibling wasm-continuity
//! repo. The domain (a monotonic u64 backed by a KV write) is trivial on
//! purpose — the point is exercising the freeze / restore / substrate /
//! kv WIT surface end-to-end.
//!
//! # Integrity contract
//!
//! `freeze` returns a fully-sealed `continuity-envelope`. The digest is
//! blake3 over the same canonical JSON encoding the native
//! `wasm-continuity` crate uses — see `src/canonical.rs` for the exact
//! layout. Splitting seal off to the host would keep the guest simpler
//! but the WIT signature (`freeze -> continuity-envelope`) forces the
//! digest to leave the guest, so it has to compute it here. The native
//! `wasm-continuity` crate on a host verifying our output must produce
//! the same bytes for the same body — the canonical structs in
//! `canonical.rs` are the crate's serde layout, copied verbatim.

// wit-bindgen expansion in bindings.rs (wasm target only). See workspace
// Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

pub mod canonical;
pub mod domain;

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds) `bindings.rs` doesn't exist because
// `cargo component build` isn't part of `cargo build --workspace`.
// Gating the whole surface produces an empty native cdylib. Mirrors
// the pattern in crates/adapter-{wasmtime,js,wamr} and the sibling
// guest-demo-* examples.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

    use core::cell::RefCell;

    use crate::canonical;
    use crate::domain::{
        COMPONENT_DIGEST_INPUT, COMPONENT_NAME, COMPONENT_VERSION, COUNTER_KEY, CounterState,
        NAMESPACE, PendingOp, WORKLOAD_ID_UUID,
    };

    use bindings::exports::wasmos::continuity::counter::Guest as CounterGuest;
    use bindings::exports::wasmos::continuity::freeze::{FreezeContext, Guest as FreezeGuest};
    use bindings::exports::wasmos::continuity::restore::Guest as RestoreGuest;
    use bindings::exports::wasmos::continuity::safe_point::Guest as SafePointGuest;
    use bindings::exports::wasmos::continuity::thaw::Guest as ThawGuest;
    use bindings::wasmos::continuity::kv as host_kv;
    use bindings::wasmos::continuity::substrate as host_substrate;
    use bindings::wasmos::continuity::types::{
        ComponentDigest, ComponentIdentity, ContinuityEnvelope, ContinuityError, Disposition,
        EffectState, EffectStatus, EnvelopeBody, Generation, Integrity, LogicalEncoding,
        LogicalState, ProfileVersion, ReplayPolicy, ResourceState, WorkloadId,
    };

    thread_local! {
        static STATE: RefCell<CounterState> = RefCell::new(CounterState::new());
    }

    fn with_state<R>(f: impl FnOnce(&mut CounterState) -> R) -> R {
        STATE.with(|s| f(&mut s.borrow_mut()))
    }

    fn workload_id() -> WorkloadId {
        let bytes = WORKLOAD_ID_UUID;
        let mut high = [0u8; 8];
        let mut low = [0u8; 8];
        high.copy_from_slice(&bytes[..8]);
        low.copy_from_slice(&bytes[8..]);
        WorkloadId {
            high: u64::from_be_bytes(high),
            low: u64::from_be_bytes(low),
        }
    }

    fn component_identity() -> ComponentIdentity {
        ComponentIdentity {
            name: COMPONENT_NAME.into(),
            version: COMPONENT_VERSION.into(),
            digest: ComponentDigest::Blake3(
                blake3::hash(COMPONENT_DIGEST_INPUT).as_bytes().to_vec(),
            ),
        }
    }

    fn canonical_component_identity() -> canonical::ComponentIdentity {
        canonical::ComponentIdentity {
            name: COMPONENT_NAME.into(),
            version: COMPONENT_VERSION.into(),
            digest: canonical::ComponentDigest::blake3_of(COMPONENT_DIGEST_INPUT),
        }
    }

    struct Component;

    impl SafePointGuest for Component {
        fn at_safe_point() -> bool {
            with_state(|s| s.pending.is_none())
        }

        fn request_safe_point() {
            // Counter is at a safe point whenever no op is pending. Nothing to
            // steer toward — freeze can be attempted immediately after the
            // pending op is reconciled.
        }
    }

    // -------------------------------------------------------------------------
    // Status codes matching the simplified WIT returns — see
    // `wit/deps/wasmos-continuity/{substrate,kv}.wit` for full semantics.
    // The demo collapses aggregate `result<T,E>` / `option<T>` host-import
    // returns into `u32` / `u64` codes to sidestep an upstream wasm-cm
    // limitation. Restoring the natural signatures is a mechanical revert
    // on both sides once wasm-cm handles memfull results for this type graph.
    // -------------------------------------------------------------------------

    // wasmos:continuity/substrate.verify-active returns u64.
    // 0 = not-active (fenced / quiescing / internal — all "surrender control").
    // non-zero = raw generation + 1 (host offsets by 1 so a bootstrapped
    // generation of 0 is distinguishable from the fault sentinel).

    // wasmos:continuity/kv.create-namespace returns u32.
    // 0 = ok, 1 = unknown-namespace (never on create), 2 = internal.
    const CNS_OK: u32 = 0;

    // wasmos:continuity/kv.apply returns u32.
    // 0 = Committed, 1 = Rejected, 2 = Uncertain, 3 = error.
    const APPLY_COMMITTED: u32 = 0;
    const APPLY_REJECTED: u32 = 1;
    const APPLY_UNCERTAIN: u32 = 2;
    const APPLY_ERROR: u32 = 3;

    impl CounterGuest for Component {
        fn value() -> u64 {
            with_state(|s| s.value)
        }

        fn increment() -> Result<u64, String> {
            let vg = host_substrate::verify_active();
            if vg == 0 {
                return Err("fenced".to_string());
            }

            let (op_id, target) = with_state(|s| {
                if s.pending.is_some() {
                    return Err("blocked-by-pending".to_string());
                }
                let target = s.value + 1;
                let op_id = format!("inc-{target}");
                Ok((op_id, target))
            })?;

            // create-namespace is idempotent — the substrate accepts repeated
            // declarations. Cheaper than tracking whether we've seen this
            // namespace before, and matches the native counter's
            // `bootstrap` flow which unconditionally creates it too.
            let cn_status = host_kv::create_namespace(NAMESPACE);
            if cn_status != CNS_OK {
                return Err(format!("create-namespace failed: status={cn_status}"));
            }

            let op = host_kv::KvOp {
                id: op_id.clone(),
                idempotency_key: Some(format!("counter:{target}")),
                kind: host_kv::KvOpKind::Put(host_kv::KvPutArgs {
                    namespace: NAMESPACE.into(),
                    key: COUNTER_KEY.into(),
                    value: CounterState::target_payload(target).to_vec(),
                }),
            };

            match host_kv::apply(&op) {
                APPLY_COMMITTED => {
                    with_state(|s| s.value = target);
                    Ok(target)
                }
                APPLY_UNCERTAIN => {
                    with_state(|s| {
                        s.pending = Some(PendingOp {
                            op_id: op_id.clone(),
                            target_value: target,
                        });
                    });
                    Err(format!("uncertain: pending op {op_id} recorded"))
                }
                APPLY_REJECTED => {
                    // Simplified return dropped the `reason` payload. See
                    // the WIT file header — the counter demo does not read
                    // it; a future workload that does must restore the
                    // natural signature first.
                    Err("rejected".to_string())
                }
                APPLY_ERROR => Err("kv error".to_string()),
                other => Err(format!("kv apply: unexpected status {other}")),
            }
        }
    }

    impl FreezeGuest for Component {
        fn freeze(_ctx: FreezeContext) -> Result<ContinuityEnvelope, ContinuityError> {
            if !Component::at_safe_point() {
                return Err(ContinuityError::NotAtSafePoint);
            }
            // Simplified verify-active: 0=fault, else raw generation + 1
            // (see host offset in `src/continuity.rs`). Subtract 1 to
            // recover the actual generation value the envelope must carry.
            let vg = host_substrate::verify_active();
            if vg == 0 {
                return Err(ContinuityError::NotAtSafePoint);
            }
            let source_gen = Generation { value: vg - 1 };

            let snapshot = with_state(|s| s.clone());
            let logical_bytes = serde_json::to_vec(&snapshot)
                .map_err(|e| ContinuityError::Internal(format!("serialize logical state: {e}")))?;

            let effect_entries = snapshot.pending.as_ref().map(|p| {
                let payload = CounterState::target_payload(p.target_value).to_vec();
                (
                    p.op_id.clone(),
                    format!("counter:{}", p.target_value),
                    payload,
                )
            });

            let wit_body = EnvelopeBody {
                envelope_version: canonical::ENVELOPE_VERSION,
                profile_version: ProfileVersion {
                    value: canonical::PROFILE_VERSION,
                },
                workload_id: workload_id(),
                source_generation: source_gen,
                component: component_identity(),
                graph_id: None,
                logical_state: LogicalState {
                    encoding: LogicalEncoding::Json,
                    bytes: logical_bytes.clone(),
                },
                resource_state: vec![ResourceState {
                    profile: "kv".into(),
                    logical_id: NAMESPACE.into(),
                    disposition: Disposition::Reconnect,
                    profile_state: vec![],
                }],
                effect_state: effect_entries
                    .as_ref()
                    .map(|(op_id, key, payload)| {
                        vec![EffectState {
                            operation_id: op_id.clone(),
                            profile: "kv".into(),
                            resource_id: NAMESPACE.into(),
                            status: EffectStatus::Indeterminate,
                            idempotency_key: Some(key.clone()),
                            replay_policy: ReplayPolicy::Idempotent,
                            payload: payload.clone(),
                        }]
                    })
                    .unwrap_or_default(),
                capability_requirements: vec![],
                compatibility_requirements: vec![],
            };

            let canonical_body = canonical::EnvelopeBody {
                envelope_version: canonical::ENVELOPE_VERSION,
                profile_version: canonical::ProfileVersion(canonical::PROFILE_VERSION),
                workload_id: canonical::WorkloadId(canonical::uuid_str::Uuid::from_bytes(
                    WORKLOAD_ID_UUID,
                )),
                source_generation: canonical::Generation(source_gen.value),
                component: canonical_component_identity(),
                graph_id: None,
                logical_state: canonical::LogicalState {
                    encoding: canonical::LogicalEncoding::Json,
                    // Match `wasm_continuity::LogicalState::new` — which the
                    // host's WIT->native converter uses to reconstruct this
                    // record — so the field appears in the canonical bytes
                    // both sides hash over. Without this, native's
                    // `verify_integrity` recomputes over a body that has
                    // `"version":1` inside `"logical_state"` while the guest
                    // hashed one that omitted the field entirely.
                    version: canonical::LOGICAL_STATE_DEFAULT_VERSION,
                    bytes: logical_bytes,
                },
                resource_state: vec![canonical::ResourceState {
                    profile: "kv".into(),
                    logical_id: NAMESPACE.into(),
                    disposition: canonical::Disposition::Reconnect,
                    profile_state: vec![],
                }],
                effect_state: effect_entries
                    .map(|(op_id, key, payload)| {
                        vec![canonical::EffectState {
                            operation_id: op_id,
                            profile: "kv".into(),
                            resource: NAMESPACE.into(),
                            status: canonical::EffectStatus::Indeterminate,
                            idempotency_key: Some(key),
                            replay_policy: canonical::ReplayPolicy::Idempotent,
                            payload,
                        }]
                    })
                    .unwrap_or_default(),
                capability_requirements: vec![],
                compatibility_requirements: vec![],
            };

            let digest = canonical_body
                .blake3_integrity()
                .map_err(|e| ContinuityError::Internal(format!("canonical bytes: {e}")))?;

            Ok(ContinuityEnvelope {
                body: wit_body,
                integrity: Integrity::Blake3(digest.to_vec()),
            })
        }
    }

    impl ThawGuest for Component {
        fn thaw() {
            // Checkpoint-in-place hook. This counter has no cached
            // derivatives to invalidate and no in-flight work to
            // requeue, so the body is a no-op. Mirrors the reference
            // guest in the sibling wasm-continuity repo
            // (`wasm-continuity-example-girder-counter::thaw`).
        }
    }

    impl RestoreGuest for Component {
        fn restore(
            envelope: ContinuityEnvelope,
            _activated_generation: Generation,
        ) -> Result<(), ContinuityError> {
            // The substrate has already verified integrity and rebound
            // resources (per the `restore.wit` contract). All the guest has
            // to do is recover its own logical state.
            match envelope.body.logical_state.encoding {
                LogicalEncoding::Json => {}
                other => {
                    return Err(ContinuityError::Rejected(format!(
                        "unsupported logical-encoding: {other:?}"
                    )));
                }
            }
            let restored: CounterState = serde_json::from_slice(&envelope.body.logical_state.bytes)
                .map_err(|e| ContinuityError::Rejected(format!("logical-state parse: {e}")))?;
            with_state(|s| *s = restored);
            Ok(())
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
