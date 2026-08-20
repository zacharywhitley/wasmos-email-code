//! ADR-0010 §Slice D.4.c — end-to-end WasmCM-lane instantiate.
//!
//! Attaches a real wasm-cm runtime-guest to a `RuntimeLaneDispatcher`,
//! wires it through a `ComponentManager<HostState>`, loads a component
//! with `{"engine":"wasmcm"}` in its provenance, and drives the
//! `wasmos.components.load` + `wasmos.components.instantiate`
//! procedures. Instantiate must succeed — which is the observable
//! proof that the whole D.4 wire-up (loader lane selection → CM
//! dispatch → runtime-side dispatcher → `RuntimeGuest::parse_component`
//! → `RuntimeGuest::instantiate_component` → `InstantiateResult::WasmCm`)
//! is functional.
//!
//! Also asserts the negative case: the SAME component load, driven
//! through a `ComponentManager` whose dispatcher has NO runtime-guest
//! attached, fails at instantiate with the "not attached" diagnostic
//! that D.4.b's error message points operators at.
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
//! Marked `#[ignore]` so a fresh clone of the wasmos repo without the
//! wasm-cm sibling checkout does not fail. Run explicitly via:
//!
//! ```sh
//! cargo test --test adr_0010_slice_d_wasmcm_lane -- --ignored
//! ```

use std::sync::Arc;

use base64::Engine as _;
use wasmos_component_manager::{
    ComponentManager, Config as CmConfig, LaneDispatcher, LinkerBuilder,
};
use wasmos_runtime::component_manager_boot::{
    RuntimeLaneDispatcher, RuntimeLinkerBuilder,
};
use wasmos_runtime::internal::HostState;
use wasmos_runtime::load_runtime_guest_bytes;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureProvider, ProcedureResult,
};
use wasmos_sql_types::Value;

/// Trivial empty-component fixture — `wat::parse_str("(component)")`.
/// Zero imports, zero exports; both wasmtime AND the wasm-cm
/// runtime-guest accept it, so it's the smallest fixture that
/// exercises the WasmCM parse+instantiate path.
fn tiny_component_bytes() -> Vec<u8> {
    wat::parse_str("(component)").expect("wat parses empty component")
}

fn tiny_component_b64() -> String {
    base64::engine::general_purpose::STANDARD.encode(tiny_component_bytes())
}

fn ctx() -> InvocationContext {
    InvocationContext {
        principal: "test:d4c".into(),
        capabilities: vec!["wasmos:component-manager/load".into()],
        correlation_id: "corr-d4c".into(),
        operation_id: None,
        cancel: Default::default(),
    }
}

/// Positive path: RuntimeLaneDispatcher wired with a real
/// RuntimeGuest handles a `{"engine":"wasmcm"}` component through
/// load → instantiate cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires wasmcm_runtime_guest.wasm; run via `cargo test --test adr_0010_slice_d_wasmcm_lane -- --ignored`"]
async fn wasm_cm_lane_load_and_instantiate_succeeds_with_runtime_guest_attached() {
    let runtime_guest_bytes = load_runtime_guest_bytes()
        .expect("wasmcm_runtime_guest.wasm — build it in wasm-cm first");
    let runtime_guest =
        wasmcm_cm_host::component_runtime::RuntimeGuest::new(&runtime_guest_bytes)
            .expect("construct RuntimeGuest from bytes");

    // Wire the CM with a linker-builder + a lane-dispatcher that has
    // the runtime-guest attached.
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let dispatcher: Arc<dyn LaneDispatcher<HostState>> =
        RuntimeLaneDispatcher::shared_with_wasmcm_runtime_guest(runtime_guest);
    let cm = ComponentManager::<HostState>::new_with_lane_dispatcher(
        CmConfig::default(),
        builder,
        dispatcher,
    )
    .expect("engine construction");

    // Load with `{"engine":"wasmcm"}` in provenance — loader tags
    // record as LaneHint::WasmCm (D.1) and the dispatcher's WasmCm
    // arm handles instantiate (D.4.b).
    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("d4c-wasmcm-fixture".into()),
                Value::String(tiny_component_b64()),
                Value::String(r#"{"engine":"wasmcm"}"#.into()),
            ],
            &ctx(),
        )
        .expect("load must succeed on the wasm-cm lane");
    let ProcedureResult::Rows(load_rows) = load_out else {
        panic!("expected Rows from load");
    };
    let Value::String(cid) = &load_rows[0] else {
        panic!("expected string handle from load, got {:?}", load_rows[0]);
    };

    // Instantiate — the observable proof that the full dispatch
    // path works. With no RuntimeGuest attached the sibling test
    // below asserts this errors; with one attached, it must succeed.
    let inst_out = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String("{}".into()),
            ],
            &ctx(),
        )
        .expect(
            "instantiate must succeed on wasm-cm lane with a RuntimeGuest attached — \
             this is the D.4.c E2E proof",
        );
    let ProcedureResult::Rows(inst_rows) = inst_out else {
        panic!("expected Rows from instantiate");
    };
    let Value::String(iid) = &inst_rows[0] else {
        panic!("expected string handle from instantiate, got {:?}", inst_rows[0]);
    };
    let parsed = uuid::Uuid::parse_str(iid).expect("parseable uuid");
    assert_eq!(parsed.get_version_num(), 7, "instantiate must return a UUIDv7");

    // Cross-check via the `instances(cid)` procedure — the row
    // exists, confirming the InstanceRecord landed in the registry.
    let list_out = cm
        .invoke("instances", &[Value::String(cid.clone())], &ctx())
        .expect("instances query must not error");
    let ProcedureResult::Rows(rows) = list_out else {
        panic!("expected Rows from instances");
    };
    assert_eq!(
        rows.len(),
        1,
        "instances(cid) must show the one WasmCm-lane instance we just created"
    );
}

/// Negative path: SAME load, but the dispatcher has NO runtime-guest
/// attached. Instantiate must fail cleanly with the D.4.b diagnostic
/// pointing at `RuntimeLaneDispatcher::with_wasmcm_runtime_guest`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasm_cm_lane_instantiate_errors_when_runtime_guest_not_attached() {
    // NO runtime-guest attached — this variant doesn't need the
    // fixture on disk, so it can run in default `cargo test`.
    let builder: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
    let dispatcher: Arc<dyn LaneDispatcher<HostState>> = RuntimeLaneDispatcher::shared();
    let cm = ComponentManager::<HostState>::new_with_lane_dispatcher(
        CmConfig::default(),
        builder,
        dispatcher,
    )
    .expect("engine construction");

    // Load succeeds — the loader doesn't need a runtime-guest, only
    // instantiate does.
    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("d4c-negative".into()),
                Value::String(tiny_component_b64()),
                Value::String(r#"{"engine":"wasmcm"}"#.into()),
            ],
            &ctx(),
        )
        .expect("load must succeed even without a runtime-guest attached");
    let ProcedureResult::Rows(load_rows) = load_out else {
        panic!("expected Rows from load");
    };
    let Value::String(cid) = &load_rows[0] else {
        panic!("expected string handle");
    };

    // Instantiate must fail — dispatcher has no guest attached.
    let err = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String("{}".into()),
            ],
            &ctx(),
        )
        .expect_err(
            "instantiate must error when the WasmCm arm of the dispatcher has no \
             RuntimeGuest attached",
        );
    let msg = format!("{err:?}");
    assert!(
        msg.contains("wasmcm runtime-guest not attached"),
        "error must name the missing-attachment condition; got: {msg}"
    );
    assert!(
        msg.contains("with_wasmcm_runtime_guest"),
        "error must point operators at the builder; got: {msg}"
    );
}
