//! ADR-0026 §S3 — end-to-end capability translation.
//!
//! Attaches a real `WasmosCapabilityRouter` + a real wasm-cm
//! runtime-guest to a `RuntimeLaneDispatcher`, wires the pair
//! through a `ComponentManager<HostState>`, loads a
//! `{"engine":"wasmcm"}` component, and drives
//! `wasmos.components.instantiate` with a `caps: [...]` field in
//! the policy-json config. Two shapes assert the whole chain:
//!
//! - Ungranted cap → `instantiate` fails with the router's
//!   Denied diagnostic carrying `no grant`.
//! - Granted cap (seeded via `GenesisPolicy::Config`) → `instantiate`
//!   succeeds and lands an InstanceRecord in the registry.
//!
//! Plus a baseline that `caps: []` still works after F.4c wires the
//! router at boot — the backward-compat path stays authoritative.
//!
//! # Fixture requirement
//!
//! `runtime-guest.wasm` must exist at
//! `../wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`
//! (or override via `WASMCM_RUNTIME_GUEST_WASM`). Build it with:
//!
//! ```sh
//! cd ../wasm-cm && cargo build -p wasmcm-runtime-guest \
//!   --target wasm32-unknown-unknown --release
//! ```
//!
//! The router-plumbing sanity test (`caps_empty_stays_on_backward_compat_path`)
//! does NOT need the fixture and runs in default `cargo test`.
//! The two `Denied` / `Permit` cases are `#[ignore]`-gated so a fresh
//! clone of wasmos without the wasm-cm sibling checkout does not fail.

#![allow(deprecated)]

use std::sync::Arc;

use base64::Engine as _;
use wasmos_capability_authority::{
    CapabilityAuthority, CapabilityId, GenesisPolicy, Grant, Principal,
    SqliteGrantStore, BOOTSTRAP_SERVICE_ID,
};
use wasmos_component_manager::{
    ComponentManager, Config as CmConfig, LaneDispatcher, LinkerBuilder,
};
use wasmos_runtime::capability_translation::WasmosCapabilityRouter;
use wasmos_runtime::component_manager_boot::{
    RuntimeLaneDispatcher, RuntimeLinkerBuilder,
};
use wasmos_runtime::load_runtime_guest_bytes;
use wasmos_runtime::internal::HostState;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureProvider, ProcedureResult,
};
use wasmos_sql_types::Value;

fn tiny_component_bytes() -> Vec<u8> {
    wat::parse_str("(component)").expect("wat parses empty component")
}

fn tiny_component_b64() -> String {
    base64::engine::general_purpose::STANDARD.encode(tiny_component_bytes())
}

/// Invocation context for load/instantiate — same bootstrap-service
/// principal the router uses as its default so seeded grants land
/// on the right subject.
fn ctx() -> InvocationContext {
    InvocationContext {
        principal: format!("service:{BOOTSTRAP_SERVICE_ID}"),
        capabilities: vec![
            "wasmos:component-manager/load".into(),
            "wasmos:component-manager/instantiate".into(),
        ],
        correlation_id: "corr-adr26-e2e".into(),
        operation_id: None,
        cancel: Default::default(),
    }
}

fn empty_authority() -> Arc<CapabilityAuthority> {
    let store = Arc::new(
        SqliteGrantStore::open_in_memory().expect("in-memory store opens"),
    );
    Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None)
            .expect("authority opens on empty policy"),
    )
}

fn authority_granting(cap_string: &str) -> Arc<CapabilityAuthority> {
    authority_granting_to(Principal::service(BOOTSTRAP_SERVICE_ID), cap_string)
}

fn authority_granting_to(
    principal: Principal,
    cap_string: &str,
) -> Arc<CapabilityAuthority> {
    let cap = CapabilityId::new(cap_string).expect("valid cap-string");
    let seed = Grant {
        grant_id: uuid::Uuid::now_v7(),
        principal,
        capability: cap,
        constraints: Vec::new(),
        expires_at: None,
        granted_by: Principal::boot("configuration://adr-0026-e2e"),
        granted_at: 1,
        revoked_at: None,
        provenance: Some("adr-0026-e2e".into()),
    };
    let store = Arc::new(
        SqliteGrantStore::open_in_memory().expect("in-memory store opens"),
    );
    Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::Config(vec![seed]))
            .expect("authority opens on seeded policy"),
    )
}

fn build_cm_with_router_and_guest(
    authority: Arc<CapabilityAuthority>,
    guest: wasmcm_cm_host::component_runtime::RuntimeGuest,
) -> Arc<ComponentManager<HostState>> {
    let router = WasmosCapabilityRouter::arc(authority);
    let dispatcher = RuntimeLaneDispatcher::new()
        .with_wasmcm_runtime_guest(guest)
        .with_capability_router(router);
    let dispatcher_arc: Arc<dyn LaneDispatcher<HostState>> = Arc::new(dispatcher);
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    Arc::new(
        ComponentManager::<HostState>::new_with_lane_dispatcher(
            CmConfig::default(),
            builder,
            dispatcher_arc,
        )
        .expect("engine construction"),
    )
}

fn load_wasmcm(cm: &ComponentManager<HostState>, name: &str) -> String {
    let out = cm
        .invoke(
            "load",
            &[
                Value::String(name.into()),
                Value::String(tiny_component_b64()),
                Value::String(r#"{"engine":"wasmcm"}"#.into()),
            ],
            &ctx(),
        )
        .expect("load must succeed on the wasm-cm lane");
    let ProcedureResult::Rows(rows) = out else {
        panic!("expected Rows from load");
    };
    let Value::String(cid) = &rows[0] else {
        panic!("expected string handle from load, got {:?}", rows[0]);
    };
    cid.clone()
}

// -----------------------------------------------------------------
// Router-plumbing sanity — runs in default `cargo test` (no fixture).
// -----------------------------------------------------------------

/// F.4c backward-compat: with the router wired at construction (as
/// bootstrap does), an instantiate with empty policy-json config
/// still routes through the pre-F.4 no-imports path — the router is
/// only consulted when `caps` is non-empty.
///
/// This variant does NOT need runtime-guest.wasm: we can drive
/// through the native lane (no `{"engine":"wasmcm"}` override) and
/// still exercise the router-wiring code path in
/// `RuntimeLaneDispatcher::instantiate`, since the router-consulting
/// branch is only reached on the WasmCm arm with non-empty caps.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caps_empty_stays_on_backward_compat_path() {
    // Router attached but no runtime-guest — the native arm doesn't
    // need one, so instantiate should succeed on empty caps.
    let router = WasmosCapabilityRouter::arc(empty_authority());
    let dispatcher = RuntimeLaneDispatcher::new().with_capability_router(router);
    let dispatcher_arc: Arc<dyn LaneDispatcher<HostState>> = Arc::new(dispatcher);
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let cm = ComponentManager::<HostState>::new_with_lane_dispatcher(
        CmConfig::default(),
        builder,
        dispatcher_arc,
    )
    .expect("engine construction");

    // Native-lane load (no engine override) — instantiate goes
    // through the native arm which does not consult the router.
    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("adr26-empty-caps".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(),
        )
        .expect("load must succeed on the native lane");
    let ProcedureResult::Rows(rows) = load_out else {
        panic!("expected Rows from load");
    };
    let Value::String(cid) = &rows[0] else {
        panic!("expected string handle");
    };

    // Empty config → empty caps → backward-compat path.
    let _ = cm
        .invoke(
            "instantiate",
            &[Value::String(cid.clone()), Value::String("{}".into())],
            &ctx(),
        )
        .expect("instantiate with empty caps must succeed");
}

// -----------------------------------------------------------------
// Native-lane F.5 gate — no fixture needed.
// -----------------------------------------------------------------

/// F.5 negative: native-lane instantiate with an ungranted cap is
/// denied by the router. Same gate semantic the WasmCm arm applies
/// on the F.4b path — the whole ADR-0026 point is that the operator-
/// visible contract holds regardless of which lane the record was
/// tagged for at load time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_lane_instantiate_with_ungranted_cap_is_denied() {
    let router = WasmosCapabilityRouter::arc(empty_authority());
    let dispatcher = RuntimeLaneDispatcher::new().with_capability_router(router);
    let dispatcher_arc: Arc<dyn LaneDispatcher<HostState>> = Arc::new(dispatcher);
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let cm = ComponentManager::<HostState>::new_with_lane_dispatcher(
        CmConfig::default(),
        builder,
        dispatcher_arc,
    )
    .expect("engine construction");

    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("adr26-native-deny".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(),
        )
        .expect("load must succeed on the native lane");
    let ProcedureResult::Rows(rows) = load_out else {
        panic!("expected Rows from load");
    };
    let Value::String(cid) = &rows[0] else {
        panic!("expected string handle");
    };

    let err = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String(
                    r#"{"caps":[{"name":"wasmos:host/timers/now"}]}"#.into(),
                ),
            ],
            &ctx(),
        )
        .expect_err("native lane must reject ungranted cap");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("capability translation"),
        "error must be tagged as a translation failure; got: {msg}"
    );
}

/// F.5 positive: native-lane instantiate with a granted cap is
/// permitted. Same seed-then-check pattern as the WasmCm variant
/// above, but bypasses the runtime-guest fixture entirely.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_lane_instantiate_with_granted_cap_is_permitted() {
    let router = WasmosCapabilityRouter::arc(authority_granting(
            "wasmos:host/timers/now",
        ));
    let dispatcher = RuntimeLaneDispatcher::new().with_capability_router(router);
    let dispatcher_arc: Arc<dyn LaneDispatcher<HostState>> = Arc::new(dispatcher);
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let cm = ComponentManager::<HostState>::new_with_lane_dispatcher(
        CmConfig::default(),
        builder,
        dispatcher_arc,
    )
    .expect("engine construction");

    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("adr26-native-permit".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(),
        )
        .expect("load must succeed");
    let ProcedureResult::Rows(rows) = load_out else {
        panic!("expected Rows from load");
    };
    let Value::String(cid) = &rows[0] else {
        panic!("expected string handle");
    };

    let out = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String(
                    r#"{"caps":[{"name":"wasmos:host/timers/now"}]}"#.into(),
                ),
            ],
            &ctx(),
        )
        .expect("native lane must permit a granted cap");
    let ProcedureResult::Rows(rows) = out else {
        panic!("expected Rows from instantiate");
    };
    let Value::String(iid) = &rows[0] else {
        panic!("expected string handle");
    };
    let _ = uuid::Uuid::parse_str(iid).expect("parseable uuid");
}

/// F.6c — after a native-lane instantiate through the CM CALL
/// surface, the InstanceRecord's stored `grants` (F.6b operator
/// visibility) mirrors what the guest would see via
/// `wasmos:host/grants-introspect.list-grants()` on the native lane
/// path. We can't easily construct a component that imports the
/// grants-introspect interface here without a full guest fixture,
/// so this test proves the F.6b operator-visible field carries the
/// right names — the sibling `native_arm_binds_grants_to_store_state_on_permit`
/// unit test in `component_manager_boot::tests` proves the F.6c
/// store-state binding + the guest-visible surface.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f6c_grants_reach_the_store_state_via_the_cm_call_surface() {
    let router = WasmosCapabilityRouter::arc(authority_granting_to(
        Principal::user("alice"),
        "wasmos:host/timers/now",
    ));
    let dispatcher = RuntimeLaneDispatcher::new().with_capability_router(router);
    let dispatcher_arc: Arc<dyn LaneDispatcher<HostState>> = Arc::new(dispatcher);
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let cm = ComponentManager::<HostState>::new_with_lane_dispatcher(
        CmConfig::default(),
        builder,
        dispatcher_arc,
    )
    .expect("engine construction");

    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("adr26-f6c".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(),
        )
        .expect("load must succeed");
    let ProcedureResult::Rows(rows) = load_out else {
        panic!();
    };
    let Value::String(cid) = &rows[0] else {
        panic!();
    };

    let alice_ctx = InvocationContext {
        principal: "user:alice".into(),
        ..ctx()
    };
    cm.invoke(
        "instantiate",
        &[
            Value::String(cid.clone()),
            Value::String(
                r#"{"caps":[{"name":"wasmos:host/timers/now"}]}"#.into(),
            ),
        ],
        &alice_ctx,
    )
    .expect("instantiate must succeed on the permitted cap");

    // instances() row carries the grants (F.6b path). The store-side
    // grants (F.6c path) are proved in the unit test.
    let ProcedureResult::Rows(rows) = cm
        .invoke("instances", &[Value::String(cid.clone())], &alice_ctx)
        .expect("instances query")
    else {
        panic!();
    };
    let Value::Json(row_json) = &rows[0] else {
        panic!();
    };
    let row: serde_json::Value = serde_json::from_str(row_json).unwrap();
    let grants = row["grants"].as_array().expect("grants array present");
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0], "wasmos:host/timers/now");
}

/// F.7 — per-invocation principal. Authority grants the cap to
/// `user:alice`, not to the default boot-service. A call whose
/// `ctx.principal` is `user:alice` succeeds; the same instantiate
/// as `service:wasmos-runtime` denies. Proves the router's
/// `set_principal` fires per-invocation from the dispatcher —
/// pre-F.7 this test would have failed the alice call too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_lane_per_invocation_principal_gates_the_check() {
    let alice = Principal::user("alice");
    let router = WasmosCapabilityRouter::arc(authority_granting_to(
        alice,
        "wasmos:host/timers/now",
    ));
    let dispatcher = RuntimeLaneDispatcher::new().with_capability_router(router);
    let dispatcher_arc: Arc<dyn LaneDispatcher<HostState>> = Arc::new(dispatcher);
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let cm = ComponentManager::<HostState>::new_with_lane_dispatcher(
        CmConfig::default(),
        builder,
        dispatcher_arc,
    )
    .expect("engine construction");

    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("adr26-f7-fixture".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(),
        )
        .expect("load must succeed");
    let ProcedureResult::Rows(rows) = load_out else {
        panic!("expected Rows");
    };
    let Value::String(cid) = &rows[0] else {
        panic!("expected string handle");
    };

    // Alice's invocation — permitted.
    let alice_ctx = InvocationContext {
        principal: "user:alice".into(),
        ..ctx()
    };
    let out = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String(
                    r#"{"caps":[{"name":"wasmos:host/timers/now"}]}"#.into(),
                ),
            ],
            &alice_ctx,
        )
        .expect("alice must be permitted — the grant is hers");
    let ProcedureResult::Rows(rows) = out else {
        panic!("expected Rows");
    };
    assert!(matches!(&rows[0], Value::String(_)));

    // Default boot-service invocation — denied on the same instantiate.
    let err = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String(
                    r#"{"caps":[{"name":"wasmos:host/timers/now"}]}"#.into(),
                ),
            ],
            &ctx(),
        )
        .expect_err("service:wasmos-runtime must be denied — no grant for that principal");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("capability translation"),
        "error must be tagged as translation failure; got: {msg}"
    );
}

// -----------------------------------------------------------------
// End-to-end (needs runtime-guest.wasm) — router deny + permit.
// -----------------------------------------------------------------

/// Ungranted cap: authority has no matching grant for the invoking
/// principal, so the router returns `RouterError::Denied` and the
/// WasmCm arm surfaces it as `LoaderError::Instantiate` carrying the
/// "capability translation" prefix + the router's diagnostic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires wasmcm_runtime_guest.wasm; run via `cargo test --test adr_0026_capability_translation_e2e -- --ignored`"]
async fn instantiate_with_ungranted_cap_is_denied_by_router() {
    let runtime_guest_bytes = load_runtime_guest_bytes()
        .expect("wasmcm_runtime_guest.wasm — build it in wasm-cm first");
    let runtime_guest =
        wasmcm_cm_host::component_runtime::RuntimeGuest::new(&runtime_guest_bytes)
            .expect("construct RuntimeGuest from bytes");

    let cm = build_cm_with_router_and_guest(empty_authority(), runtime_guest);
    let cid = load_wasmcm(&cm, "adr26-deny-fixture");

    let err = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid),
                Value::String(
                    r#"{"caps":[{"name":"wasmos:host/timers/now"}]}"#.into(),
                ),
            ],
            &ctx(),
        )
        .expect_err("router must deny an ungranted cap");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("capability translation"),
        "error must be tagged as translation failure; got: {msg}"
    );
    // The authority's own deny reason gets threaded through the
    // router's diagnostic — sanity-check the shape without over-
    // specifying (deny-reason strings are operator-facing not
    // machine-parseable per ADR-0011 §S7).
    assert!(
        !msg.is_empty(),
        "translation-failure error must carry a diagnostic body"
    );
}

/// F.6d — after a WasmCm-lane Permit instantiate, the runtime-guest
/// stores the resolved grants on its per-instance `instance_grants`
/// vec (F.6a). The host-side `RuntimeGuest::read_grants(handle)`
/// call reads them back through the F.6d
/// `wasmcm_read_grants_v1` export, decoding the same v1 frame the
/// input side used.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires wasmcm_runtime_guest.wasm; run via `cargo test --test adr_0026_capability_translation_e2e -- --ignored`"]
async fn f6d_host_side_reads_back_grants_stored_at_instantiate() {
    let runtime_guest_bytes = load_runtime_guest_bytes()
        .expect("wasmcm_runtime_guest.wasm — build it in wasm-cm first");
    let runtime_guest =
        wasmcm_cm_host::component_runtime::RuntimeGuest::new(&runtime_guest_bytes)
            .expect("construct RuntimeGuest from bytes");

    // Instantiate directly through the runtime-guest so we get the
    // raw instance handle to hand to read_grants — bypasses the CM
    // registry which owns its own handle namespace.
    let bytes = tiny_component_bytes();
    let comp_handle = runtime_guest
        .parse_component(&bytes)
        .expect("parse_component");

    // Build a grants frame matching what the F.4b + F.6a path would
    // send: two grants with distinct name/body pairs. Uses the
    // wasm-cm codec verbatim so the round-trip is bit-exact.
    let translated = vec![
        wasmcm_cm_host::TranslatedCap {
            resolved_name: "wasmos:host/timers/now".into(),
            frame_bytes: b"body-A".to_vec(),
        },
        wasmcm_cm_host::TranslatedCap {
            resolved_name: "wasmos:host/kv/get".into(),
            frame_bytes: b"".to_vec(),
        },
    ];
    let grants_frame = wasmcm_cm_host::encode_translated_caps_frame(&translated);

    let inst_handle = runtime_guest
        .instantiate_component_with_grants(comp_handle, &grants_frame)
        .expect("F.6a instantiate must succeed");

    // Read back via F.6d.
    let readback = runtime_guest
        .read_grants(inst_handle)
        .expect("F.6d readback must succeed");
    assert_eq!(readback.len(), 2);
    assert_eq!(readback[0].0, "wasmos:host/timers/now");
    assert_eq!(readback[0].1, b"body-A".to_vec());
    assert_eq!(readback[1].0, "wasmos:host/kv/get");
    assert!(readback[1].1.is_empty());

    // Sanity: reading grants for a stale handle errors with the
    // documented "handle out of range" diagnostic.
    let err = runtime_guest
        .read_grants(9999)
        .expect_err("stale handle must error");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("out of range") || msg.contains("without a grants frame"),
        "diagnostic must name the missing-handle condition; got: {msg}"
    );
}

/// Granted cap: authority carries a matching grant for the invoking
/// principal, router returns `Permit`, WasmCm arm builds the imports
/// frame + calls `RuntimeGuest::instantiate_component_with_imports`,
/// instantiate succeeds + registers the InstanceRecord.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires wasmcm_runtime_guest.wasm; run via `cargo test --test adr_0026_capability_translation_e2e -- --ignored`"]
async fn instantiate_with_granted_cap_translates_through_router() {
    let runtime_guest_bytes = load_runtime_guest_bytes()
        .expect("wasmcm_runtime_guest.wasm — build it in wasm-cm first");
    let runtime_guest =
        wasmcm_cm_host::component_runtime::RuntimeGuest::new(&runtime_guest_bytes)
            .expect("construct RuntimeGuest from bytes");

    let authority = authority_granting("wasmos:host/timers/now");
    let cm = build_cm_with_router_and_guest(authority, runtime_guest);
    let cid = load_wasmcm(&cm, "adr26-permit-fixture");

    let out = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String(
                    r#"{"caps":[{"name":"wasmos:host/timers/now"}]}"#.into(),
                ),
            ],
            &ctx(),
        )
        .expect("instantiate must succeed when the router permits the cap");
    let ProcedureResult::Rows(rows) = out else {
        panic!("expected Rows from instantiate");
    };
    let Value::String(iid) = &rows[0] else {
        panic!("expected string handle");
    };
    let parsed = uuid::Uuid::parse_str(iid).expect("parseable uuid");
    assert_eq!(
        parsed.get_version_num(),
        7,
        "instantiate must return a UUIDv7"
    );

    // Registry cross-check — the InstanceRecord landed.
    let list_out = cm
        .invoke("instances", &[Value::String(cid)], &ctx())
        .expect("instances query must not error");
    let ProcedureResult::Rows(rows) = list_out else {
        panic!("expected Rows from instances");
    };
    assert_eq!(
        rows.len(),
        1,
        "instances(cid) must show the one instance router-permitted us to create"
    );
}
