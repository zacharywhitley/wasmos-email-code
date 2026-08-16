//! End-to-end integration test that ties the compiled
//! `guest-continuity-counter` component to the WasmOS Wasmtime host
//! bindings.
//!
//! Sibling to `tests/host_continuity.rs` — the smoke suite that
//! bypasses wasmtime and calls the `Host` trait impls directly. This
//! file does the cross-boundary version: instantiate the guest
//! component in a real `wasmtime::Store`, exercise the counter
//! workload's exported interfaces through the WIT boundary, and prove
//! the freeze / restore round-trip works end-to-end.
//!
//! # Fixture resolution
//!
//! The guest `.wasm` is located via, in order:
//!
//! 1. `GUEST_CONTINUITY_COUNTER_WASM` — explicit path override.
//! 2. A pre-built artefact in the ephemeral scratchpad the
//!    sibling guest agent produced.
//! 3. Building the guest at test time via `cargo component build
//!    --release` inside `examples/guest-continuity-counter/`.
//!
//! (3) requires `cargo-component`; if it isn't installed the panic
//! message tells the user to `cargo install cargo-component`.

#![allow(deprecated)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use uuid::Uuid;

use wasm_continuity::{
    CapabilityRequirement as WcCapabilityRequirement,
    CompatibilityRequirement as WcCompatibilityRequirement,
    ComponentDigest as WcComponentDigest, ComponentIdentity as WcComponentIdentity,
    ContinuityEnvelope as WcContinuityEnvelope, Disposition as WcDisposition,
    EffectState as WcEffectState, EffectStatus as WcEffectStatus, EnvelopeBody as WcEnvelopeBody,
    Generation as WcGeneration, Integrity as WcIntegrity, LogicalEncoding as WcLogicalEncoding,
    LogicalState as WcLogicalState, ProfileVersion as WcProfileVersion,
    ReplayPolicy as WcReplayPolicy, ResourceState as WcResourceState, WorkloadId as WcWorkloadId,
};

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use wasmos_runtime::continuity::ContinuityCtx;
use wasmos_runtime::internal::HostState;

// Bindgen for the guest-facing world. Only used inside this test file
// to give us typed helpers for calling the guest's exports and typed
// records for the arguments the WIT-side exports expect.
//
// The `Host` traits this expands to sit in a distinct module path from
// the ones in `src/continuity.rs`; the linker registrations still
// resolve via WIT interface identity (`wasmos:continuity/substrate@
// 0.1.0` etc.) so nothing double-registers.
wasmtime::component::bindgen!({
    path: "wit",
    world: "wasmos:continuity/counter-workload",
});

use exports::wasmos::continuity::freeze::FreezeContext;
use wasmos::continuity::types as counter_types;

// ---------------------------------------------------------------------------
// Guest .wasm resolution.
// ---------------------------------------------------------------------------

const SCRATCHPAD_WASM: &str = "/private/tmp/claude-501/\
-Users-zacharywhitley-git-wasm-continuity/\
cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-guest-counter/\
wasm32-unknown-unknown/release/guest_continuity_counter.wasm";

fn guest_wasm_path() -> &'static PathBuf {
    static CACHED: OnceLock<PathBuf> = OnceLock::new();
    CACHED.get_or_init(resolve_guest_wasm)
}

fn resolve_guest_wasm() -> PathBuf {
    // 1. Explicit env override.
    if let Ok(p) = std::env::var("GUEST_CONTINUITY_COUNTER_WASM") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "GUEST_CONTINUITY_COUNTER_WASM={} does not exist",
            path.display()
        );
        return path;
    }

    // 2. Pre-built scratchpad artefact from the guest-side agent.
    let scratchpad = PathBuf::from(SCRATCHPAD_WASM);
    if scratchpad.exists() {
        return scratchpad;
    }

    // 3. Build at test time via cargo-component.
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let guest_dir = workspace_root.join("examples/guest-continuity-counter");
    assert!(
        guest_dir.exists(),
        "guest crate directory missing: {}",
        guest_dir.display()
    );

    let status = Command::new("cargo")
        .args(["component", "build", "--profile", "wasm-release"])
        .current_dir(&guest_dir)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to spawn `cargo component build`: {e}. \
                 Is cargo-component installed? Try `cargo install cargo-component`."
            )
        });
    assert!(
        status.success(),
        "`cargo component build` failed for guest-continuity-counter — \
         see stderr above (cargo-component installed?)"
    );

    // Post-build candidates — respect CARGO_TARGET_DIR if set and
    // fall back to the crate-local target dir. The recipe builds under
    // `[profile.wasm-release]` (`wasm-release/` output dir); the
    // `release/` fallback covers users with a stale pre-profile build
    // still on disk.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(t) = std::env::var_os("CARGO_TARGET_DIR") {
        candidates.push(
            PathBuf::from(&t)
                .join("wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
        );
        candidates.push(
            PathBuf::from(t)
                .join("wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
        );
    }
    candidates.push(
        guest_dir.join("target/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
    );
    candidates
        .push(guest_dir.join("target/wasm32-unknown-unknown/release/guest_continuity_counter.wasm"));
    candidates.push(
        workspace_root
            .join("target/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
    );
    candidates.push(
        workspace_root.join("target/wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
    );

    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    panic!(
        "built guest but couldn't find output in any of these candidate paths: {candidates:#?}"
    );
}

// ---------------------------------------------------------------------------
// Engine / linker helpers.
// ---------------------------------------------------------------------------

fn load_engine_and_component() -> (Engine, Component) {
    let engine = Engine::default();
    let component = Component::from_file(&engine, guest_wasm_path())
        .expect("load guest_continuity_counter.wasm");
    (engine, component)
}

fn linker_for_test(engine: &Engine) -> Linker<HostState> {
    let mut linker: Linker<HostState> = Linker::new(engine);
    // Only wire what the counter-workload guest actually imports:
    // `wasmos:continuity/{substrate,kv}`. The `types` interface has
    // no functions and needs no linker handler.
    wasmos_runtime::internal::caps::continuity(&mut linker, |s| s)
        .expect("wire wasmos:continuity/{substrate,kv}");
    linker
}

fn fresh_host() -> HostState {
    let ctx = ContinuityCtx::bootstrap(WcWorkloadId::new());
    HostState::new().with_continuity(ctx)
}

// ---------------------------------------------------------------------------
// WIT `continuity-envelope` -> `wasm_continuity::ContinuityEnvelope`
// conversion.
//
// The wasm_continuity types are the ones that carry the canonical-JSON
// serde layout `ContinuityEnvelope::verify_integrity` recomputes over.
// The guest's `canonical.rs` mirrors that layout field-for-field; the
// invariant this file proves is that the round-trip through wit-bindgen
// + this converter matches.
// ---------------------------------------------------------------------------

fn wit_generation_to_wc(g: counter_types::Generation) -> WcGeneration {
    WcGeneration::new(g.value)
}

fn wit_workload_id_to_wc(w: counter_types::WorkloadId) -> WcWorkloadId {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&w.high.to_be_bytes());
    bytes[8..].copy_from_slice(&w.low.to_be_bytes());
    WcWorkloadId::from_uuid(Uuid::from_bytes(bytes))
}

fn wit_component_digest_to_wc(d: counter_types::ComponentDigest) -> WcComponentDigest {
    match d {
        counter_types::ComponentDigest::Blake3(bytes) => {
            let arr: [u8; 32] = bytes.as_slice().try_into().unwrap_or_else(|_| {
                panic!(
                    "blake3 component digest must be 32 bytes, got {}",
                    bytes.len()
                )
            });
            WcComponentDigest::Blake3(arr)
        }
    }
}

fn wit_component_identity_to_wc(c: counter_types::ComponentIdentity) -> WcComponentIdentity {
    WcComponentIdentity {
        name: c.name,
        version: c.version,
        digest: wit_component_digest_to_wc(c.digest),
    }
}

fn wit_logical_encoding_to_wc(e: counter_types::LogicalEncoding) -> WcLogicalEncoding {
    match e {
        counter_types::LogicalEncoding::Opaque => WcLogicalEncoding::Opaque,
        counter_types::LogicalEncoding::Json => WcLogicalEncoding::Json,
        counter_types::LogicalEncoding::Postcard => WcLogicalEncoding::Postcard,
        counter_types::LogicalEncoding::Bincode => WcLogicalEncoding::Bincode,
        counter_types::LogicalEncoding::Cbor => WcLogicalEncoding::Cbor,
        counter_types::LogicalEncoding::Custom(s) => WcLogicalEncoding::Custom(s),
    }
}

fn wit_logical_state_to_wc(s: counter_types::LogicalState) -> WcLogicalState {
    WcLogicalState::new(wit_logical_encoding_to_wc(s.encoding), s.bytes)
}

fn wit_disposition_to_wc(d: counter_types::Disposition) -> WcDisposition {
    match d {
        counter_types::Disposition::Revalidate => WcDisposition::Revalidate,
        counter_types::Disposition::Recreate => WcDisposition::Recreate,
        counter_types::Disposition::Reconnect => WcDisposition::Reconnect,
        counter_types::Disposition::Reject => WcDisposition::Reject,
        counter_types::Disposition::Reauthorize => WcDisposition::Reauthorize,
    }
}

fn wit_resource_state_to_wc(r: counter_types::ResourceState) -> WcResourceState {
    WcResourceState {
        profile: r.profile,
        logical_id: r.logical_id,
        disposition: wit_disposition_to_wc(r.disposition),
        profile_state: r.profile_state,
    }
}

fn wit_effect_status_to_wc(s: counter_types::EffectStatus) -> WcEffectStatus {
    match s {
        counter_types::EffectStatus::NotStarted => WcEffectStatus::NotStarted,
        counter_types::EffectStatus::InFlight => WcEffectStatus::InFlight,
        counter_types::EffectStatus::Completed => WcEffectStatus::Completed,
        counter_types::EffectStatus::Failed => WcEffectStatus::Failed,
        counter_types::EffectStatus::Indeterminate => WcEffectStatus::Indeterminate,
    }
}

fn wit_replay_policy_to_wc(p: counter_types::ReplayPolicy) -> WcReplayPolicy {
    match p {
        counter_types::ReplayPolicy::Idempotent => WcReplayPolicy::Idempotent,
        counter_types::ReplayPolicy::Query => WcReplayPolicy::Query,
        counter_types::ReplayPolicy::Compensate => WcReplayPolicy::Compensate,
        counter_types::ReplayPolicy::Never => WcReplayPolicy::Never,
    }
}

fn wit_effect_state_to_wc(e: counter_types::EffectState) -> WcEffectState {
    WcEffectState {
        operation_id: e.operation_id,
        profile: e.profile,
        // WIT calls this `resource-id` (because `resource` is a
        // WIT keyword); the native crate calls it `resource`.
        resource: e.resource_id,
        status: wit_effect_status_to_wc(e.status),
        idempotency_key: e.idempotency_key,
        replay_policy: wit_replay_policy_to_wc(e.replay_policy),
        payload: e.payload,
    }
}

fn wit_capability_requirement_to_wc(
    c: counter_types::CapabilityRequirement,
) -> WcCapabilityRequirement {
    WcCapabilityRequirement {
        name: c.name,
        scope: c.scope,
        // The WIT contract passes claims as caller-serialised JSON;
        // wasm_continuity holds them as an already-parsed value. An
        // empty / null string maps to Value::Null which the native
        // serde attr skips — matching the guest's canonical serializer.
        claims: if c.claims_json.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&c.claims_json).expect("claims-json must parse as JSON")
        },
    }
}

fn wit_compatibility_requirement_to_wc(
    c: counter_types::CompatibilityRequirement,
) -> WcCompatibilityRequirement {
    WcCompatibilityRequirement {
        feature: c.feature,
        minimum_version: c.minimum_version,
        reason: c.reason,
    }
}

fn wit_envelope_body_to_wc(b: counter_types::EnvelopeBody) -> WcEnvelopeBody {
    // `EnvelopeBody` is `#[non_exhaustive]`; use the crate's own
    // constructor + `with_*` builders and then mutate the `pub` fields
    // that don't have a `with_` helper.
    let mut body = WcEnvelopeBody::new(
        wit_workload_id_to_wc(b.workload_id),
        wit_generation_to_wc(b.source_generation),
        wit_component_identity_to_wc(b.component),
        wit_logical_state_to_wc(b.logical_state),
    )
    .with_profile_version(WcProfileVersion(b.profile_version.value))
    .with_resource_state(
        b.resource_state
            .into_iter()
            .map(wit_resource_state_to_wc)
            .collect(),
    )
    .with_effect_state(
        b.effect_state
            .into_iter()
            .map(wit_effect_state_to_wc)
            .collect(),
    )
    .with_capability_requirements(
        b.capability_requirements
            .into_iter()
            .map(wit_capability_requirement_to_wc)
            .collect(),
    )
    .with_compatibility_requirements(
        b.compatibility_requirements
            .into_iter()
            .map(wit_compatibility_requirement_to_wc)
            .collect(),
    );

    // Preserve the guest-declared envelope-version (rather than the
    // default `ENVELOPE_VERSION` `::new` picks) so a version mismatch
    // would surface as an integrity mismatch, not silently fall through.
    body.envelope_version = b.envelope_version;
    if let Some(g) = b.graph_id {
        body = body.with_graph_id(g);
    }
    body
}

fn wit_integrity_to_wc(i: counter_types::Integrity) -> WcIntegrity {
    match i {
        counter_types::Integrity::Blake3(bytes) => {
            let arr: [u8; 32] = bytes
                .as_slice()
                .try_into()
                .unwrap_or_else(|_| panic!("blake3 integrity must be 32 bytes, got {}", bytes.len()));
            WcIntegrity::Blake3(arr)
        }
    }
}

fn wit_envelope_to_wc(e: counter_types::ContinuityEnvelope) -> WcContinuityEnvelope {
    WcContinuityEnvelope {
        body: wit_envelope_body_to_wc(e.body),
        integrity: wit_integrity_to_wc(e.integrity),
    }
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[test]
fn guest_bootstrap_and_increment_across_the_wit_boundary() {
    let (engine, component) = load_engine_and_component();
    let linker = linker_for_test(&engine);
    let mut store = Store::new(&engine, fresh_host());

    let bindings = CounterWorkload::instantiate(&mut store, &component, &linker)
        .expect("instantiate counter-workload guest");

    // Three increments through the WIT boundary — each of these
    // internally calls substrate.verify-active and kv.apply on the
    // Rust-side ContinuityCtx.
    for i in 1..=3 {
        let after = bindings
            .wasmos_continuity_counter()
            .call_increment(&mut store)
            .expect("call_increment host-side must succeed")
            .expect("guest-side increment must succeed");
        assert_eq!(after, i, "guest-reported value after increment #{i}");
    }

    let value = bindings
        .wasmos_continuity_counter()
        .call_value(&mut store)
        .expect("call_value host-side must succeed");
    assert_eq!(value, 3);
}

#[test]
fn guest_freeze_produces_an_integrity_valid_envelope() {
    let (engine, component) = load_engine_and_component();
    let linker = linker_for_test(&engine);
    let mut store = Store::new(&engine, fresh_host());

    let bindings = CounterWorkload::instantiate(&mut store, &component, &linker)
        .expect("instantiate counter-workload guest");

    for _ in 0..3 {
        bindings
            .wasmos_continuity_counter()
            .call_increment(&mut store)
            .expect("call_increment host-side ok")
            .expect("increment must succeed");
    }

    let wit_envelope = bindings
        .wasmos_continuity_freeze()
        .call_freeze(&mut store, &FreezeContext { reason: None })
        .expect("call_freeze host-side must succeed")
        .expect("guest-side freeze must succeed");

    let native = wit_envelope_to_wc(wit_envelope);
    native
        .verify_integrity()
        .expect("envelope integrity must round-trip guest canonical <-> wasm_continuity canonical");
}

#[test]
fn guest_restore_after_freeze_reproduces_state_in_a_fresh_instance() {
    // ---- Session A — increment to 5 then freeze. ----
    let (engine_a, component_a) = load_engine_and_component();
    let linker_a = linker_for_test(&engine_a);
    let mut store_a = Store::new(&engine_a, fresh_host());
    let bindings_a = CounterWorkload::instantiate(&mut store_a, &component_a, &linker_a)
        .expect("instantiate A");
    for _ in 0..5 {
        bindings_a
            .wasmos_continuity_counter()
            .call_increment(&mut store_a)
            .expect("A increment host-side ok")
            .expect("A increment must succeed");
    }
    let envelope = bindings_a
        .wasmos_continuity_freeze()
        .call_freeze(&mut store_a, &FreezeContext { reason: None })
        .expect("A freeze host-side ok")
        .expect("A freeze must succeed");
    // Sanity: source generation is 0 for a bootstrapped ctx that hasn't
    // been through a freeze/restore cycle. Guards against a semantic
    // drift where verify-active starts returning something else.
    assert_eq!(envelope.body.source_generation.value, 0);

    // ---- Session B — fresh engine, fresh HostState (fresh KvStore),
    //      fresh component instance. ----
    let (engine_b, component_b) = load_engine_and_component();
    let linker_b = linker_for_test(&engine_b);
    let mut store_b = Store::new(&engine_b, fresh_host());
    let bindings_b = CounterWorkload::instantiate(&mut store_b, &component_b, &linker_b)
        .expect("instantiate B");

    // Pre-restore, the fresh instance's counter reads as 0.
    let before = bindings_b
        .wasmos_continuity_counter()
        .call_value(&mut store_b)
        .expect("B value pre-restore");
    assert_eq!(before, 0, "fresh instance must start at 0");

    let activated = counter_types::Generation {
        value: envelope.body.source_generation.value + 1,
    };
    bindings_b
        .wasmos_continuity_restore()
        .call_restore(&mut store_b, &envelope, activated)
        .expect("B restore host-side ok")
        .expect("B restore must succeed");

    let after = bindings_b
        .wasmos_continuity_counter()
        .call_value(&mut store_b)
        .expect("B value post-restore");
    assert_eq!(
        after, 5,
        "restored instance must observe the frozen counter value"
    );
}
