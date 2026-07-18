//! Cross-executor equivalence smoke test.
//!
//! Executes a Phase 6 manifest carrying one `verify(allow)` and one
//! `produce(ok)` component through both the native
//! [`fc_runtime::Executor`] and the wasmtime-backed
//! [`fc_runtime_wasmtime::WasmtimeExecutor`], then asserts that the
//! two [`fc_runtime::RuntimeResult`]s agree on every field both
//! executors populate.
//!
//! # Wave-13 asymmetry closed
//!
//! The wave-9 asymmetry — native [`fc_runtime::Executor`] used to
//! write producer outputs into [`fc_runtime::RuntimeResult::attributes`]
//! (the flat wave-8 bag) in addition to the per-role
//! [`fc_runtime::RuntimeResult::produced_attributes`] surface, while
//! [`fc_runtime_wasmtime::WasmtimeExecutor`] only wrote to
//! `produced_attributes` — has been closed. Both executors now leave
//! [`fc_runtime::RuntimeResult::attributes`] empty (framing is only
//! surfaced to guests through `HostCtx` / the guest-visible `ctx`
//! resource, never leaked onto the runtime result), and this parity
//! test now asserts equality on `attributes` alongside every other
//! field on the runtime result.

use std::collections::BTreeMap;

use fc_artifact::component_id;
use fc_context::{Attribute, AttributeValue, Attributes, Decision};
use fc_manifest::{ComponentRole, Principal};
use fc_runtime::{ComponentBehaviour, ComponentRegistry, Executor};
use fc_runtime_wasmtime::WasmtimeExecutor;
use fc_testing::{
    build_signed_envelope, ManifestBuilder, Phase6GuestBuilder, StubSigner,
};

const NOW: i64 = 1_800_000_100;
const ISSUED: i64 = 1_800_000_000;
const EXPIRES: i64 = 1_800_003_600;

fn issuer_principal() -> Principal {
    Principal::DidWeb("issuer.example.com".into())
}

fn signer_principal() -> Principal {
    Principal::DidWeb("signer.example.com".into())
}

#[test]
// Cross-executor parity test — reads the deprecated
// `RuntimeResult.attributes` field on both executors to guard the
// wave-15 empty-bag invariant. The deprecated reads are load-bearing
// regression coverage, not code that should migrate.
#[allow(deprecated)]
fn native_and_wasmtime_executors_agree_on_verify_allow_plus_produce() {
    // -----------------------------------------------------------------
    // Guest byte fixtures — the wasmtime executor consumes these
    // verbatim. The native executor is driven by closures registered
    // under the same component ids so both paths see the same
    // manifest.
    // -----------------------------------------------------------------
    let verify_bytes =
        Phase6GuestBuilder::verify_only_allow().expect("verify_only_allow builds");
    let produce_input: &[(&str, AttributeValue)] =
        &[("parity.probe", AttributeValue::Boolean(true))];
    let produce_bytes =
        Phase6GuestBuilder::produce(produce_input).expect("produce_ok builds");

    let verify_id = component_id(&verify_bytes);
    let produce_id = component_id(&produce_bytes);

    // -----------------------------------------------------------------
    // A single Phase 6 manifest declares both components. The
    // wasmtime path fetches guest bytes from the embedded bag by id;
    // the native path looks the ids up in the registry.
    // -----------------------------------------------------------------
    let manifest = ManifestBuilder::new(issuer_principal())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("verify", ComponentRole::Verify, verify_bytes.clone())
        .embed("produce", ComponentRole::Produce, produce_bytes.clone())
        .build();

    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(verify_id, verify_bytes.clone());
    embedded.insert(produce_id, produce_bytes.clone());

    // -----------------------------------------------------------------
    // Sign with StubSigner + verify structurally (no keyed trust) so
    // the same Verification drives both executors. The stub signer
    // is fine here — no cryptographic verification runs, and the
    // executors do not consult the signature payload.
    // -----------------------------------------------------------------
    let signer = StubSigner::ed25519(signer_principal());
    let (envelope_bytes, _cookie_id) =
        build_signed_envelope(&manifest, embedded, &signer).expect("build envelope");
    let verifier = fc_verify::Verifier::builder()
        .trusted_signer(signer_principal())
        .now(NOW)
        .build()
        .expect("verifier builder complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("structural verify accepts the stub-signed envelope");

    // -----------------------------------------------------------------
    // Native executor: register closures that match the guest
    // semantics one-to-one.
    // -----------------------------------------------------------------
    let mut registry = ComponentRegistry::new();
    registry.register(
        verify_id,
        ComponentBehaviour::Verify(Box::new(|_ctx| Decision::Allow)),
    );
    registry.register(
        produce_id,
        ComponentBehaviour::Produce(Box::new(|_ctx| Attributes {
            entries: vec![Attribute {
                key: "parity.probe".to_string(),
                value: AttributeValue::Boolean(true),
            }],
        })),
    );
    let native_result = Executor::new()
        .with_now(NOW)
        .execute(&verification, &registry)
        .expect("native execute");

    // -----------------------------------------------------------------
    // Wasmtime executor: hand the same Verification through the wasm
    // guest path.
    // -----------------------------------------------------------------
    let wasmtime_executor = WasmtimeExecutor::new()
        .expect("wasmtime engine constructs")
        .with_now(NOW);
    let wasmtime_result = wasmtime_executor
        .execute(&verification)
        .expect("wasmtime execute");

    // -----------------------------------------------------------------
    // Decision parity — both must be Decision::Allow.
    // -----------------------------------------------------------------
    assert_eq!(
        native_result.decision,
        Decision::Allow,
        "native executor decision should be Allow, got {:?}",
        native_result.decision,
    );
    assert_eq!(
        wasmtime_result.decision,
        Decision::Allow,
        "wasmtime executor decision should be Allow, got {:?}",
        wasmtime_result.decision,
    );
    assert_eq!(
        native_result.decision, wasmtime_result.decision,
        "cross-executor decision parity",
    );

    // -----------------------------------------------------------------
    // produced_attributes parity — the parity.probe attribute must
    // be visible on both surfaces and the two vectors must match
    // element-for-element.
    // -----------------------------------------------------------------
    let native_probe = native_result
        .produced_attributes
        .iter()
        .find(|a| a.key == "parity.probe")
        .expect("native produced_attributes carries parity.probe");
    assert_eq!(native_probe.value, AttributeValue::Boolean(true));
    let wasmtime_probe = wasmtime_result
        .produced_attributes
        .iter()
        .find(|a| a.key == "parity.probe")
        .expect("wasmtime produced_attributes carries parity.probe");
    assert_eq!(wasmtime_probe.value, AttributeValue::Boolean(true));
    assert_eq!(
        native_result.produced_attributes, wasmtime_result.produced_attributes,
        "cross-executor produced_attributes parity",
    );

    // -----------------------------------------------------------------
    // attributes parity — both executors leave the flat wave-8
    // attributes bag empty post wave-13. Framing attributes still
    // reach guests through the runtime-supplied ctx, but they are
    // never surfaced onto RuntimeResult.attributes.
    // -----------------------------------------------------------------
    assert!(
        native_result.attributes.entries.is_empty(),
        "native executor flat attributes bag must be empty, got {:?}",
        native_result.attributes,
    );
    assert!(
        wasmtime_result.attributes.entries.is_empty(),
        "wasmtime executor flat attributes bag must be empty, got {:?}",
        wasmtime_result.attributes,
    );
    assert_eq!(
        native_result.attributes, wasmtime_result.attributes,
        "cross-executor attributes parity",
    );

    // -----------------------------------------------------------------
    // grants / delegations / explanations parity — none of the three
    // surfaces should carry any entries for this trivial manifest.
    // -----------------------------------------------------------------
    assert!(
        native_result.grants.is_empty(),
        "native executor grants must be empty, got {:?}",
        native_result.grants,
    );
    assert!(
        wasmtime_result.grants.is_empty(),
        "wasmtime executor grants must be empty, got {:?}",
        wasmtime_result.grants,
    );
    assert_eq!(
        native_result.grants, wasmtime_result.grants,
        "cross-executor grants parity",
    );

    assert!(
        native_result.delegations.is_empty(),
        "native executor delegations must be empty, got {:?}",
        native_result.delegations,
    );
    assert!(
        wasmtime_result.delegations.is_empty(),
        "wasmtime executor delegations must be empty, got {:?}",
        wasmtime_result.delegations,
    );
    assert_eq!(
        native_result.delegations, wasmtime_result.delegations,
        "cross-executor delegations parity",
    );

    assert!(
        native_result.explanations.is_empty(),
        "native executor explanations must be empty, got {:?}",
        native_result.explanations,
    );
    assert!(
        wasmtime_result.explanations.is_empty(),
        "wasmtime executor explanations must be empty, got {:?}",
        wasmtime_result.explanations,
    );
    assert_eq!(
        native_result.explanations, wasmtime_result.explanations,
        "cross-executor explanations parity",
    );
}
