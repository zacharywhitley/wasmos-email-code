//! ADR-0026 §F.6e step 5 (2026-08-12) — end-to-end validation that
//! the WasmCm-lane instantiate arm (F.4b) registers a working
//! `wasmcm:host/grants-introspect@0.1.0` provider whose callbacks
//! return the exact grants the router translated for this instance.
//!
//! This is the "prototype end-to-end" scope from ADR-0026 F.6e.
//!
//! # What this test does NOT do
//!
//! A workload component that ACTUALLY imports `grants-introspect`
//! and calls `list-grants` / `has-grant` from inside the sandbox is
//! deferred: writing such a workload by hand as a `.wat` requires
//! the full component-model canon-lift/lower plumbing for `string`
//! params and `list<record>` returns, and the alternative
//! (a componentized Rust crate with `wit-bindgen`) is an
//! order-of-magnitude larger scaffolding effort.
//!
//! Instead this test exercises the wire path through the callback
//! registry, which is the same closure a workload's canon-lower
//! trampoline would ultimately dispatch to via
//! `wasmcm_host_call_v2`. What's proven:
//!
//! 1. Instantiate via F.4b (WasmCm lane, non-empty caps) registers
//!    exactly two new callbacks under a single fresh
//!    `provider_handle` — one for `list-grants` (func_idx 0), one
//!    for `has-grant` (func_idx 1).
//! 2. Invoking `has-grant(name)` with a granted cap-string returns
//!    the canonical `bool=true` result frame; with a NON-granted
//!    cap-string returns `bool=false`.
//! 3. Invoking `list-grants()` returns a well-formed
//!    `[header][TAG_LIST][list_len]` prefix whose element count
//!    matches the number of caps the router permitted.
//!
//! # Fixture requirement
//!
//! `runtime-guest.wasm` must exist. `#[ignore]`-gated because it's
//! a workspace-built artefact.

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
use wasmos_runtime::internal::HostState;
use wasmos_runtime::load_runtime_guest_bytes;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureProvider, ProcedureResult,
};
use wasmos_sql_types::Value;

/// Component that declares an import for
/// `wasmcm:host/grants-introspect@0.1.0`. Only the scalar-only
/// `has-grant(string) -> bool` subset of the interface is declared
/// — sufficient to trip the F.4b arm's declared-import silent-typo
/// guard (which is what step-5 needs to exercise the wire path).
/// The `list-grants() -> list<grant>` half of the WIT requires a
/// record type inside the imported instance type; the wasmtime
/// component validator rejects anonymous-record types inside an
/// imported instance type (`instance not valid to be used as
/// import`), and wiring a properly-exported named record type from
/// hand-written WAT is far more effort than a "prototype end-to-end"
/// step warrants when the F.4b arm registers both callbacks
/// regardless of which subset the component declares — see the test
/// docstring for the trade-off notes. A workload that fully uses
/// the WIT surface would be built via `wit-component` at a later
/// milestone.
fn wat_component_importing_grants_introspect() -> Vec<u8> {
    let wat = r#"
    (component
      (type $ty (instance
        (type $f (func (param "name" string) (result bool)))
        (export "has-grant" (func (type $f)))
      ))
      (import "wasmcm:host/grants-introspect@0.1.0" (instance (type $ty)))
    )
    "#;
    wat::parse_str(wat).expect("wat parses grants-introspect-importing component")
}

fn fixture_component_b64() -> String {
    base64::engine::general_purpose::STANDARD
        .encode(wat_component_importing_grants_introspect())
}

fn ctx() -> InvocationContext {
    InvocationContext {
        principal: format!("service:{BOOTSTRAP_SERVICE_ID}"),
        capabilities: vec![
            "wasmos:component-manager/load".into(),
            "wasmos:component-manager/instantiate".into(),
        ],
        correlation_id: "corr-adr26-f6e-step5".into(),
        operation_id: None,
        cancel: Default::default(),
    }
}

fn seed_grant(cap_string: &str) -> Grant {
    let cap = CapabilityId::new(cap_string).expect("valid cap-string");
    Grant {
        grant_id: uuid::Uuid::now_v7(),
        principal: Principal::service(BOOTSTRAP_SERVICE_ID),
        capability: cap,
        constraints: Vec::new(),
        expires_at: None,
        granted_by: Principal::boot("configuration://adr-0026-f6e-step5"),
        granted_at: 1,
        revoked_at: None,
        provenance: Some("adr-0026-f6e-step5".into()),
    }
}

fn authority_granting_many(cap_strings: &[&str]) -> Arc<CapabilityAuthority> {
    let seeds: Vec<Grant> = cap_strings.iter().map(|c| seed_grant(c)).collect();
    let store = Arc::new(
        SqliteGrantStore::open_in_memory().expect("in-memory store opens"),
    );
    Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::Config(seeds))
            .expect("authority opens on seeded policy"),
    )
}

fn build_cm(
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
                Value::String(fixture_component_b64()),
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

/// Synthetic args-frame carrying one `VString(name)` — mirrors what
/// the runtime-guest's canon-lower trampoline sends when a workload
/// calls `has-grant(name)`.
fn string_arg_frame(name: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + name.len());
    buf.extend_from_slice(&[0u8; 4]); // total_bytes placeholder
    buf.extend_from_slice(&1u32.to_le_bytes()); // count = 1
    buf.extend_from_slice(&12u32.to_le_bytes()); // TAG_STRING
    #[allow(clippy::cast_possible_truncation)]
    buf.extend_from_slice(&(name.len() as u32).to_le_bytes());
    buf.extend_from_slice(name.as_bytes());
    #[allow(clippy::cast_possible_truncation)]
    let total = buf.len() as u32;
    buf[..4].copy_from_slice(&total.to_le_bytes());
    buf
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires wasmcm_runtime_guest.wasm; run via `cargo test --test adr_0026_f6e_step5_e2e -- --ignored`"]
async fn wasmcm_arm_registers_grants_introspect_provider_and_serves_router_grants(
) {
    // Fixture guard — skip cleanly on a fresh clone.
    let Ok(runtime_guest_bytes) = load_runtime_guest_bytes() else {
        eprintln!("skipping: wasmcm_runtime_guest.wasm not built");
        return;
    };
    let runtime_guest =
        wasmcm_cm_host::component_runtime::RuntimeGuest::new(&runtime_guest_bytes)
            .expect("construct RuntimeGuest from bytes");

    // Snapshot the shared registry so we can diff after the F.4b arm
    // fires. Callbacks is Arc-shared with the runtime-guest instance
    // — cloning here does not detach from later registrations.
    let callbacks = runtime_guest.__callbacks();
    let keys_before: std::collections::HashSet<(u32, u32)> =
        callbacks.keys().into_iter().collect();

    // Two granted caps; the F.4b arm will translate both and hand
    // them to the per-instance grants-introspect provider.
    let granted = vec!["wasmos:host/kv/get", "wasmos:host/timers/now"];
    let ungranted = "wasmos:host/audit/append";
    let authority = authority_granting_many(&granted);
    let cm = build_cm(authority, runtime_guest);
    let cid = load_wasmcm(&cm, "adr26-f6e-step5-fixture");

    let out = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String(
                    r#"{"caps":[{"name":"wasmos:host/kv/get"},{"name":"wasmos:host/timers/now"}]}"#
                        .into(),
                ),
            ],
            &ctx(),
        )
        .expect("instantiate must succeed when the router permits both caps");
    let ProcedureResult::Rows(_) = out else {
        panic!("expected Rows from instantiate");
    };

    // Diff the registry — F.4b registered a fresh provider handle
    // with exactly two callbacks (list-grants=0, has-grant=1).
    let keys_after: std::collections::HashSet<(u32, u32)> =
        callbacks.keys().into_iter().collect();
    let new_keys: Vec<(u32, u32)> =
        keys_after.difference(&keys_before).copied().collect();
    assert_eq!(
        new_keys.len(),
        2,
        "F.4b arm must register exactly 2 new callbacks; got {new_keys:?}"
    );
    let handles: std::collections::HashSet<u32> =
        new_keys.iter().map(|(h, _)| *h).collect();
    assert_eq!(
        handles.len(),
        1,
        "both new callbacks must share one provider handle; got handles {handles:?}"
    );
    let provider_handle = *handles.iter().next().unwrap();
    let func_idxs: std::collections::HashSet<u32> =
        new_keys.iter().map(|(_, f)| *f).collect();
    let expected: std::collections::HashSet<u32> = [0u32, 1u32].into();
    assert_eq!(
        func_idxs, expected,
        "new callbacks must be at func_idx 0 (list-grants) + 1 (has-grant); got {func_idxs:?}"
    );

    // Lookup + invoke has-grant(granted_name) — should return true.
    let has_cb = callbacks
        .lookup(provider_handle, 1)
        .expect("has-grant callback must be registered");
    let true_frame = has_cb(&string_arg_frame(granted[0]))
        .expect("has-grant on a granted cap must succeed");
    assert_bool_result_frame(&true_frame, true, "granted cap must yield true");

    // has-grant(ungranted_name) — should return false.
    let false_frame = has_cb(&string_arg_frame(ungranted))
        .expect("has-grant on an ungranted cap must succeed");
    assert_bool_result_frame(
        &false_frame,
        false,
        "ungranted cap must yield false",
    );

    // Lookup + invoke list-grants() with an empty args-frame —
    // returns a well-formed `[hdr][count=1][TAG_LIST][list_len=2]`
    // prefix, one element per router-permitted cap.
    let list_cb = callbacks
        .lookup(provider_handle, 0)
        .expect("list-grants callback must be registered");
    let list_frame = list_cb(&[]).expect("list-grants must succeed");
    assert!(
        list_frame.len() >= 16,
        "list-grants result frame too short: len={}",
        list_frame.len()
    );
    let total = u32::from_le_bytes(list_frame[0..4].try_into().unwrap()) as usize;
    assert_eq!(
        total,
        list_frame.len(),
        "list-grants total_bytes header must match frame length"
    );
    let count = u32::from_le_bytes(list_frame[4..8].try_into().unwrap());
    assert_eq!(count, 1, "one top-level value (the list)");
    let tag_list = u32::from_le_bytes(list_frame[8..12].try_into().unwrap());
    assert_eq!(tag_list, 13, "top-level value must be TAG_LIST=13");
    let list_len = u32::from_le_bytes(list_frame[12..16].try_into().unwrap());
    #[allow(clippy::cast_possible_truncation)]
    let expected_len = granted.len() as u32;
    assert_eq!(
        list_len, expected_len,
        "list-grants must return one element per router-permitted cap"
    );
}

/// Assert a bool-return frame is well-formed and carries `expected`.
/// Frame layout: `[u32 total][u32 count=1][u32 TAG_BOOL=1][u8 value]`.
fn assert_bool_result_frame(frame: &[u8], expected: bool, ctx: &str) {
    assert_eq!(frame.len(), 13, "{ctx}: bool frame must be 13 bytes");
    let total = u32::from_le_bytes(frame[0..4].try_into().unwrap()) as usize;
    assert_eq!(total, frame.len(), "{ctx}: total_bytes header must match");
    let count = u32::from_le_bytes(frame[4..8].try_into().unwrap());
    assert_eq!(count, 1, "{ctx}: count must be 1");
    let tag = u32::from_le_bytes(frame[8..12].try_into().unwrap());
    assert_eq!(tag, 0, "{ctx}: TAG_BOOL must be 0");
    let val = frame[12];
    assert_eq!(val, u8::from(expected), "{ctx}: bool value mismatch");
}
