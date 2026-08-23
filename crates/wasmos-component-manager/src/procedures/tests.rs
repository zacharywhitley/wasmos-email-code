use super::*;
use base64::Engine as _;
use wasmos_sql_types::procedures::ProcedureProvider;

#[test]
fn parse_requested_caps_empty_and_absent_are_empty_vec() {
    assert!(parse_requested_caps("").unwrap().is_empty());
    assert!(parse_requested_caps("   ").unwrap().is_empty());
    assert!(parse_requested_caps("{}").unwrap().is_empty());
    assert!(parse_requested_caps(r#"{"other":"field"}"#).unwrap().is_empty());
}

#[test]
fn parse_requested_caps_reads_name_only_and_with_scope() {
    let caps = parse_requested_caps(
        r#"{"caps":[
            {"name":"wasmos:host/timers/now"},
            {"name":"wasmos:host/network/send","scope":"target=example.com"}
        ]}"#,
    )
    .expect("valid caps parse");
    assert_eq!(caps.len(), 2);
    assert_eq!(caps[0].name, "wasmos:host/timers/now");
    assert_eq!(caps[0].scope, None);
    assert_eq!(caps[1].name, "wasmos:host/network/send");
    assert_eq!(caps[1].scope.as_deref(), Some("target=example.com"));
}

#[test]
fn parse_requested_caps_rejects_ill_shaped_inputs() {
    // Not JSON.
    assert!(parse_requested_caps("not json").is_err());
    // Not an object.
    assert!(parse_requested_caps("[1,2,3]").is_err());
    // caps is not an array.
    assert!(parse_requested_caps(r#"{"caps":"nope"}"#).is_err());
    // Entry is not an object.
    assert!(parse_requested_caps(r#"{"caps":["nope"]}"#).is_err());
    // Missing name.
    assert!(parse_requested_caps(r#"{"caps":[{}]}"#).is_err());
    // Non-string name.
    assert!(parse_requested_caps(r#"{"caps":[{"name":42}]}"#).is_err());
    // Non-string / non-null scope.
    assert!(parse_requested_caps(
        r#"{"caps":[{"name":"x","scope":42}]}"#
    )
    .is_err());
}

#[test]
fn parse_requested_caps_null_scope_is_none() {
    let caps = parse_requested_caps(
        r#"{"caps":[{"name":"wasmos:host/timers/now","scope":null}]}"#,
    )
    .unwrap();
    assert_eq!(caps.len(), 1);
    assert_eq!(caps[0].scope, None);
}

/// Minimum viable component bytes for tests exercising the
/// Slice-B compile path. `wat::parse_str("(component)")` is
/// the same fixture the loader unit tests use.
fn tiny_component_bytes() -> Vec<u8> {
    wat::parse_str("(component)").expect("wat parses empty component")
}

/// Base64-encoded tiny component — the form the Slice-B loader
/// accepts via the bytes-branch of `resolve_source`.
fn tiny_component_b64() -> String {
    base64::engine::general_purpose::STANDARD.encode(tiny_component_bytes())
}

fn ctx(op: Option<&str>) -> InvocationContext {
    InvocationContext {
        principal: "test-principal".into(),
        capabilities: vec!["wasmos:component-manager/load".into()],
        correlation_id: "corr-unit".into(),
        operation_id: op.map(str::to_owned),
        cancel: Default::default(),
    }
}

#[test]
fn load_returns_fabricated_uuid_and_list_sees_it() {
    let cm = ComponentManager::<()>::default();
    let out = cm
        .invoke(
            "load",
            &[
                Value::String("demo".into()),
                Value::String(tiny_component_b64()),
                Value::String(r#"{}"#.into()),
            ],
            &ctx(None),
        )
        .expect("load");
    let ProcedureResult::Rows(rows) = out else {
        panic!("expected Rows");
    };
    assert_eq!(rows.len(), 1);
    let Value::String(id_str) = &rows[0] else {
        panic!("expected string handle");
    };
    let id = Uuid::parse_str(id_str).expect("parseable uuid");
    assert_eq!(id.get_version_num(), 7);

    let listed = cm.invoke("list", &[], &ctx(None)).expect("list");
    let ProcedureResult::Rows(list_rows) = listed else {
        panic!("expected Rows");
    };
    assert_eq!(list_rows.len(), 1);
    let Value::Json(row) = &list_rows[0] else {
        panic!("expected Json cell");
    };
    assert!(row.contains(id_str), "list row must include fabricated id");
    // Slice B — row now carries real sha256 + size.
    assert!(
        row.contains(r#""lane":"native""#),
        "real load lands on native lane: {row}"
    );
    assert!(
        !row.contains(r#""sha256":""""#),
        "sha256 must not be empty after real compile: {row}"
    );
}

#[test]
fn idempotent_load_returns_same_handle() {
    let cm = ComponentManager::<()>::default();
    let b64 = tiny_component_b64();
    let call = |op: &str| {
        cm.invoke(
            "load",
            &[
                Value::String("demo".into()),
                Value::String(b64.clone()),
                Value::String("{}".into()),
            ],
            &ctx(Some(op)),
        )
        .expect("load")
    };
    let first = call("op-1");
    let second = call("op-1");
    assert_eq!(format!("{first:?}"), format!("{second:?}"));
    // A fresh operation_id creates a new handle.
    let third = call("op-2");
    assert_ne!(format!("{first:?}"), format!("{third:?}"));
}

#[test]
fn load_bad_bytes_surfaces_invalid_argument() {
    // Slice-B compile error should map to InvalidArgument via
    // `loader_err`. Pass base64 of 3-byte garbage — resolves,
    // then wasmtime rejects on parse.
    let cm = ComponentManager::<()>::default();
    let b64 =
        base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
    let err = cm
        .invoke(
            "load",
            &[
                Value::String("bad".into()),
                Value::String(b64),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect_err("must reject");
    assert!(matches!(err, ProcedureError::InvalidArgument(_)), "{err:?}");
    // And no partial registry row.
    let ProcedureResult::Rows(rows) =
        cm.invoke("list", &[], &ctx(None)).unwrap()
    else {
        panic!()
    };
    assert!(rows.is_empty(), "failed load must not leave a row: {rows:?}");
}

#[test]
fn instantiate_requires_loaded_component() {
    // Slice C: instantiate against an unknown component_id is
    // NotFound (was InvalidArgument via referential-integrity
    // guard in Slice A/B — Slice C hoists the lookup ahead of
    // the wasmtime call so we can distinguish "component id
    // not known" from "wasmtime rejected the compile" cleanly).
    let cm = ComponentManager::<()>::default();
    let bogus = Uuid::now_v7().to_string();
    let err = cm
        .invoke(
            "instantiate",
            &[Value::String(bogus), Value::String("{}".into())],
            &ctx(None),
        )
        .expect_err("must reject dangling instantiate");
    assert_eq!(err, ProcedureError::NotFound, "got {err:?}");
}

#[test]
fn instantiate_returns_uuidv7_and_registers_live_instance() {
    // Slice-C contract: instantiate against a real loaded
    // component returns a UUIDv7 handle AND the instances()
    // listing gains a row referencing it.
    let cm = ComponentManager::<()>::default();
    let ProcedureResult::Rows(load_rows) = cm
        .invoke(
            "load",
            &[
                Value::String("c".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load")
    else {
        panic!("expected Rows from load");
    };
    let Value::String(cid) = &load_rows[0] else {
        panic!("string handle expected")
    };

    let ProcedureResult::Rows(inst_rows) = cm
        .invoke(
            "instantiate",
            &[Value::String(cid.clone()), Value::String("{}".into())],
            &ctx(None),
        )
        .expect("instantiate")
    else {
        panic!("expected Rows from instantiate");
    };
    assert_eq!(inst_rows.len(), 1);
    let Value::String(iid) = &inst_rows[0] else {
        panic!("string handle expected");
    };
    let parsed = Uuid::parse_str(iid).expect("parseable uuid");
    assert_eq!(parsed.get_version_num(), 7, "must be UUIDv7");

    // instances(cid) shows the row.
    let ProcedureResult::Rows(inst_list) = cm
        .invoke(
            "instances",
            &[Value::String(cid.clone())],
            &ctx(None),
        )
        .expect("instances")
    else {
        panic!("expected Rows from instances")
    };
    assert_eq!(inst_list.len(), 1);
}

#[test]
fn instances_row_carries_grants_field_from_policy_json_caps() {
    // ADR-0026 §Rollout F.6b — instantiate with a `caps: [...]`
    // list in the policy-json config; the resulting instances()
    // row surfaces the resolved cap-strings in its `grants`
    // field. Empty config path leaves grants empty; documented
    // as the pre-F.4 backward-compat shape.
    //
    // NOTE: this test drives against the null LaneDispatcher +
    // NullLinkerBuilder, so the F.4 dispatcher gate never sees
    // the caps (the CM's handle_instantiate parses caps out of
    // config and passes them to the dispatcher, which in the
    // test setup is the LaneAgnosticNativeDispatcher below
    // that IGNORES them). What we're proving here is the CM-side
    // stashing on InstanceRecord + emission via instances()
    // rows — the router-gate itself is covered by the wasmos-
    // runtime E2E tests.
    let cm = ComponentManager::<()>::default();
    let ProcedureResult::Rows(load_rows) = cm
        .invoke(
            "load",
            &[
                Value::String("c".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load")
    else {
        panic!();
    };
    let Value::String(cid) = &load_rows[0] else {
        panic!();
    };

    // Empty config → empty grants.
    cm.invoke(
        "instantiate",
        &[Value::String(cid.clone()), Value::String("{}".into())],
        &ctx(None),
    )
    .expect("instantiate empty caps");
    let ProcedureResult::Rows(rows) = cm
        .invoke("instances", &[Value::String(cid.clone())], &ctx(None))
        .expect("instances")
    else {
        panic!();
    };
    let Value::Json(row_json) = &rows[0] else {
        panic!();
    };
    let row: serde_json::Value = serde_json::from_str(row_json).unwrap();
    assert_eq!(
        row["grants"],
        serde_json::Value::Array(vec![]),
        "empty-caps instantiate must produce an empty grants array"
    );

    // caps: [{"name": ...}] → grants array carries the name.
    cm.invoke(
        "instantiate",
        &[
            Value::String(cid.clone()),
            Value::String(
                r#"{"caps":[
                    {"name":"wasmos:host/timers/now"},
                    {"name":"wasmos:host/kv/get","scope":"key=user/*"}
                ]}"#
                    .into(),
            ),
        ],
        &ctx(None),
    )
    .expect("instantiate with caps");
    let ProcedureResult::Rows(rows) = cm
        .invoke("instances", &[Value::String(cid.clone())], &ctx(None))
        .expect("instances")
    else {
        panic!();
    };
    // Two instances now — find the one with grants.
    let with_grants = rows
        .iter()
        .filter_map(|v| match v {
            Value::Json(s) => Some(s.clone()),
            _ => None,
        })
        .map(|s| serde_json::from_str::<serde_json::Value>(&s).unwrap())
        .find(|r| r["grants"].as_array().map(|a| !a.is_empty()).unwrap_or(false))
        .expect("one instance must carry non-empty grants");
    let grants = with_grants["grants"].as_array().unwrap();
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0], "wasmos:host/timers/now");
    assert_eq!(grants[1], "wasmos:host/kv/get");
}

#[test]
fn stop_removes_live_instance() {
    // Slice-C: stop should route through remove_instance and
    // the record's Arc<Mutex<Store>> should drop. Observed via
    // the post-stop instances() call being empty.
    let cm = ComponentManager::<()>::default();
    let ProcedureResult::Rows(load_rows) = cm
        .invoke(
            "load",
            &[
                Value::String("c".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load")
    else {
        panic!()
    };
    let Value::String(cid) = &load_rows[0] else {
        panic!()
    };
    let ProcedureResult::Rows(inst_rows) = cm
        .invoke(
            "instantiate",
            &[Value::String(cid.clone()), Value::String("{}".into())],
            &ctx(None),
        )
        .expect("instantiate")
    else {
        panic!()
    };
    let Value::String(iid) = &inst_rows[0] else {
        panic!()
    };

    match cm
        .invoke("stop", &[Value::String(iid.clone())], &ctx(None))
        .expect("stop")
    {
        ProcedureResult::Void => {}
        other => panic!("expected Void, got {other:?}"),
    }

    let ProcedureResult::Rows(list) = cm
        .invoke("instances", &[], &ctx(None))
        .expect("instances")
    else {
        panic!()
    };
    assert!(list.is_empty(), "stop must remove the instance");
}

#[test]
fn unload_cascades_and_stop_removes_instance() {
    let cm = ComponentManager::<()>::default();
    let ProcedureResult::Rows(rows) = cm
        .invoke(
            "load",
            &[
                Value::String("c".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .unwrap()
    else {
        panic!("expected Rows");
    };
    let Value::String(cid) = &rows[0] else {
        panic!("string");
    };
    let inst = cm
        .invoke(
            "instantiate",
            &[Value::String(cid.clone()), Value::String("{}".into())],
            &ctx(None),
        )
        .unwrap();
    let ProcedureResult::Rows(inst_rows) = inst else {
        panic!("Rows");
    };
    let Value::String(iid) = &inst_rows[0] else {
        panic!("string");
    };

    // stop the instance
    cm.invoke("stop", &[Value::String(iid.clone())], &ctx(None))
        .expect("stop");
    let ProcedureResult::Rows(list) =
        cm.invoke("instances", &[], &ctx(None)).unwrap()
    else {
        panic!("Rows");
    };
    assert!(list.is_empty(), "stop must remove the instance");

    // unload the component; cascades if we had left an instance.
    cm.invoke("unload", &[Value::String(cid.clone())], &ctx(None))
        .expect("unload");
    let ProcedureResult::Rows(list) =
        cm.invoke("list", &[], &ctx(None)).unwrap()
    else {
        panic!("Rows");
    };
    assert!(list.is_empty(), "unload must remove the component");
}

#[test]
fn instances_filter_by_component_id() {
    let cm = ComponentManager::<()>::default();
    let b64 = tiny_component_b64();
    let load = |name: &str| {
        let ProcedureResult::Rows(rows) = cm
            .invoke(
                "load",
                &[
                    Value::String(name.into()),
                    Value::String(b64.clone()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .unwrap()
        else {
            panic!()
        };
        let Value::String(id) = &rows[0] else {
            panic!()
        };
        id.clone()
    };
    let c1 = load("c1");
    let c2 = load("c2");

    let instantiate = |cid: &str| {
        cm.invoke(
            "instantiate",
            &[Value::String(cid.into()), Value::String("{}".into())],
            &ctx(None),
        )
        .unwrap();
    };
    instantiate(&c1);
    instantiate(&c1);
    instantiate(&c2);

    let count = |arg: Vec<Value>| {
        let ProcedureResult::Rows(rows) =
            cm.invoke("instances", &arg, &ctx(None)).unwrap()
        else {
            panic!()
        };
        rows.len()
    };
    assert_eq!(count(vec![]), 3);
    assert_eq!(count(vec![Value::String(c1)]), 2);
    assert_eq!(count(vec![Value::String(c2)]), 1);
}

#[test]
fn start_runs_real_load_and_instantiate_and_records_component_plus_instance() {
    // ADR-0010 §Slice E landed — `start` routes through the
    // real `loader::load` + `cm.lane_dispatcher.instantiate`
    // path rather than the Slice-A `load_into_registry` stub.
    // The source must therefore be a real component-model
    // artifact (base64 fixture) rather than a placeholder.
    let cm = ComponentManager::<()>::default();
    let out = cm
        .invoke(
            "start",
            &[
                Value::String("boot-me".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("start");
    let ProcedureResult::WorkflowId(id) = out else {
        panic!("expected WorkflowId, got {out:?}");
    };
    // ADR-0014 §S3 — workflow-id is `cm:<uuidv7>`.
    let (prefix, tail) = id
        .split_once(':')
        .expect("workflow id must be `<prefix>:<tail>`");
    assert_eq!(prefix, crate::workflow_provider::CM_WORKFLOW_PREFIX);
    let wf = Uuid::parse_str(tail).expect("workflow id tail parseable");
    assert_eq!(wf.get_version_num(), 7);

    // The real start pipeline registered BOTH a component and an
    // instance. Guards against a regression where Slice E's
    // instantiate step gets dropped and start reverts to
    // load-only.
    let ProcedureResult::Rows(components) =
        cm.invoke("list", &[], &ctx(None)).unwrap()
    else {
        panic!("Rows expected from list")
    };
    assert_eq!(
        components.len(),
        1,
        "start must register exactly one component"
    );
    let ProcedureResult::Rows(instances) = cm
        .invoke("instances", &[], &ctx(None))
        .unwrap()
    else {
        panic!("Rows expected from instances")
    };
    assert_eq!(
        instances.len(),
        1,
        "start must also register exactly one instance"
    );
}

#[test]
fn idempotency_ring_evicts_after_capacity() {
    let mut cache = IdempotencyCache::default();
    for i in 0..(IDEMPOTENCY_SLOTS + 5) {
        cache.put(format!("op-{i}"), ProcedureResult::Void);
    }
    assert_eq!(cache.len(), IDEMPOTENCY_SLOTS);
    // Earliest 5 entries evicted.
    assert!(cache.get("op-0").is_none());
    assert!(cache.get("op-4").is_none());
    assert!(cache.get("op-5").is_some());
    assert!(cache
        .get(&format!("op-{}", IDEMPOTENCY_SLOTS + 4))
        .is_some());
}

#[test]
fn unknown_procedure_returns_not_found() {
    let cm = ComponentManager::<()>::default();
    let err = cm
        .invoke("nope", &[], &ctx(None))
        .expect_err("unknown must NotFound");
    assert_eq!(err, ProcedureError::NotFound);
}

/// ADR-0022 §Rollout §Slice D — scaffold test that locks in the
/// design invariant "WasmCM lane's `instantiate_component` routes
/// through the same `LinkerBuilder` as the native lane". The real
/// WasmCM-lane dispatch itself is out of scope for ADR-0022 (it
/// lands with ADR-0010 §Slice D — see
/// `crates/wasmos-component-manager/src/loader.rs` module docs).
/// Slice D of ADR-0022 is the *invariant test*: whatever lane a
/// record's `LaneHint` names, `handle_instantiate` must call the
/// embedder's `LinkerBuilder`.
///
/// The scaffold loads a component through the native path,
/// re-tags its record to [`crate::registry::LaneHint::WasmCm`]
/// via [`crate::registry::Registry::find_component_mut`], then
/// drives the `instantiate` procedure and asserts a counting
/// [`LinkerBuilder`] impl was invoked exactly once — proving
/// the LinkerBuilder path is not conditional on
/// `LaneHint::Native`. When ADR-0010 Slice D adds a real
/// WasmCM-lane dispatch to `handle_instantiate`, that dispatch
/// MUST still call `loader::instantiate_component` (or a sibling
/// that also consumes `cm.linker_builder.as_ref()`) or this
/// test regresses.
#[test]
fn wasm_cm_lane_tag_still_routes_through_linker_builder() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wasmtime::component::Linker;

    /// Counting [`LinkerBuilder<()>`] — increments a shared
    /// counter on each `add_to_linker`. Registers nothing on
    /// the linker itself (the fixture the test loads is the
    /// import-free `wat::parse_str("(component)")`, so no
    /// registration is needed for instantiate to succeed).
    struct CountingBuilder {
        counter: Arc<AtomicUsize>,
    }
    impl crate::LinkerBuilder<()> for CountingBuilder {
        fn add_to_linker(
            &self,
            _linker: &mut Linker<()>,
        ) -> wasmtime::Result<()> {
            self.counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn build_store_state(&self) {}
    }

    /// Test dispatcher that routes BOTH Native and WasmCm through
    /// the native path — proving the ADR-0022 §Slice D invariant
    /// (LinkerBuilder is called regardless of lane tag) under the
    /// D.2 dispatch layer. A production embedder that wires a
    /// real wasm-cm-aware dispatcher must also route WasmCm
    /// through code that consumes `builder` — the invariant is
    /// what makes both native and WasmCm lanes see the same host
    /// caps.
    struct LaneAgnosticNativeDispatcher;
    impl crate::LaneDispatcher<()> for LaneAgnosticNativeDispatcher {
        fn instantiate(
            &self,
            _lane: crate::registry::LaneHint,
            engine: &wasmtime::Engine,
            compiled: &Component,
            _source_envelope: &str,
            builder: &dyn crate::LinkerBuilder<()>,
            _caps: &[crate::RequestedCap],
            _principal: &str,
        ) -> Result<crate::InstantiateResult<()>, crate::loader::LoaderError> {
            crate::instantiate_component(engine, compiled, builder)
        }
    }

    let counter = Arc::new(AtomicUsize::new(0));
    let builder: Arc<dyn crate::LinkerBuilder<()>> =
        Arc::new(CountingBuilder {
            counter: Arc::clone(&counter),
        });
    let cm = ComponentManager::<()>::new_with_lane_dispatcher(
        crate::provider::Config::default(),
        builder,
        Arc::new(LaneAgnosticNativeDispatcher),
    )
    .expect("engine construction infallible in practice");

    // Load a real component through the native path so a
    // compiled artifact is attached to the record — the
    // `handle_instantiate` prelude requires it.
    let ProcedureResult::Rows(load_rows) = cm
        .invoke(
            "load",
            &[
                Value::String("wasm-cm-scaffold".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load")
    else {
        panic!("expected Rows from load");
    };
    let Value::String(cid_str) = &load_rows[0] else {
        panic!("string handle expected");
    };
    let component_id = Uuid::parse_str(cid_str).expect("uuid");

    // Re-tag the loaded record's lane to `WasmCm` — as-if
    // ADR-0010 Slice D's lane-selection logic had chosen the
    // synthesized-guest lane at load time.
    {
        let mut state = cm.state.lock().expect("state lock");
        let record = state
            .registry
            .find_component_mut(component_id)
            .expect("record just loaded above");
        record.lane = crate::registry::LaneHint::WasmCm;
    }

    // Baseline: the load path itself does not touch the
    // linker builder (linker construction happens on
    // instantiate, not load), so the counter must be zero
    // here. Guards against a false-positive where a future
    // refactor moves LinkerBuilder invocation to load time.
    assert_eq!(
        counter.load(Ordering::SeqCst),
        0,
        "LinkerBuilder must not run at load time — only instantiate touches the linker"
    );

    // Drive instantiate. The record now carries
    // `LaneHint::WasmCm`; the ADR-0022 Slice D invariant is
    // that `handle_instantiate` still calls the LinkerBuilder.
    cm.invoke(
        "instantiate",
        &[
            Value::String(cid_str.clone()),
            Value::String("{}".into()),
        ],
        &ctx(None),
    )
    .expect("instantiate must succeed even with WasmCm-tagged record");

    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "ADR-0022 Slice D invariant — WasmCm-tagged instantiate \
         must invoke the LinkerBuilder exactly once (native-lane \
         behaviour), so `wasmos:host/*` caps compose identically \
         on both lanes"
    );
}

/// ADR-0010 §Slice D.2 — with the default (null) lane dispatcher,
/// a WasmCm-tagged record surfaces a clear "not attached" error
/// at instantiate rather than silently downgrading to native.
/// Complements the scaffold test above: that one asserts a
/// real-embedder dispatcher preserves the LinkerBuilder invariant;
/// this one asserts an unwired dispatcher fails safe.
#[test]
fn null_lane_dispatcher_errors_on_wasm_cm_tagged_record() {
    let cm = ComponentManager::<()>::default();
    let ProcedureResult::Rows(load_rows) = cm
        .invoke(
            "load",
            &[
                Value::String("null-lane-dispatcher-test".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load")
    else {
        panic!("expected Rows from load");
    };
    let Value::String(cid_str) = &load_rows[0] else {
        panic!("string handle expected");
    };
    let component_id = Uuid::parse_str(cid_str).expect("uuid");

    // Re-tag as WasmCm — normally the load path would tag this
    // via `{"engine":"wasmcm"}` in provenance, but the default
    // ComponentManager wires NullLaneDispatcher which errors on
    // the WasmCm arm.
    {
        let mut state = cm.state.lock().expect("state lock");
        let record = state
            .registry
            .find_component_mut(component_id)
            .expect("record just loaded above");
        record.lane = crate::registry::LaneHint::WasmCm;
    }

    let err = cm
        .invoke(
            "instantiate",
            &[
                Value::String(cid_str.clone()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect_err("null dispatcher must error on WasmCm-tagged record");
    let ProcedureError::InvalidArgument(msg) = err else {
        panic!("expected InvalidArgument, got {err:?}");
    };
    assert!(
        msg.contains("wasmcm lane not attached"),
        "error must name the missing-attachment condition; got: {msg}"
    );
}

// -----------------------------------------------------------------
// Audit emission — ADR-0016 lifecycle events for
// `wasmos.components.component.{load,remove}`. Mirrors the
// in-memory recorder-sink pattern shipped by
// `wasmos-chronos::procedures::tests` and
// `wasmos-capability-authority::procedures::tests`.
// -----------------------------------------------------------------

use crate::provider::Config;
use std::sync::{Arc, Mutex};
use wasmos_audit::{AuditEvent, AuditId, AuditSink, Outcome};

/// In-memory [`AuditSink`] that records every event it receives.
/// Used by the audit-emission tests to assert kind / action /
/// outcome / subject / resource / field shapes without pulling
/// the real secure-log backend.
#[derive(Debug, Default)]
struct RecorderSink(Mutex<Vec<AuditEvent>>);

impl AuditSink for RecorderSink {
    fn record(&self, event: AuditEvent) -> AuditId {
        self.0.lock().unwrap().push(event);
        vec![0u8; 32]
    }
}

impl RecorderSink {
    fn events(&self) -> Vec<AuditEvent> {
        self.0.lock().unwrap().clone()
    }
}

fn make_manager_with_audit() -> (Arc<RecorderSink>, ComponentManager<()>) {
    let sink = Arc::new(RecorderSink::default());
    let cm = ComponentManager::<()>::new_with_audit(
        Config::default(),
        Arc::clone(&sink) as Arc<dyn AuditSink>,
    )
    .expect("engine construction infallible in practice");
    (sink, cm)
}

#[test]
fn load_success_emits_expected_audit_event() {
    let (sink, cm) = make_manager_with_audit();
    let result = cm
        .invoke(
            "load",
            &[
                Value::String("demo".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load");
    let component_id = match result {
        ProcedureResult::Rows(rows) => match &rows[0] {
            Value::String(s) => s.clone(),
            other => panic!("expected string handle, got {other:?}"),
        },
        other => panic!("expected Rows, got {other:?}"),
    };

    let events = sink.events();
    assert_eq!(
        events.len(),
        1,
        "one audit event per successful load-component call",
    );
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.component.load");
    assert_eq!(e.action, "load-component");
    assert_eq!(e.outcome, Outcome::Success);
    // Subject is the CALL principal, verbatim — the manager does
    // not lift it into a typed PrincipalRef the way Chronos does.
    assert_eq!(e.subject.as_deref(), Some("test-principal"));
    assert_eq!(
        e.resource.as_deref(),
        Some(format!("component:{component_id}").as_str()),
        "resource must be `component:{{id}}`",
    );
    // Required fields per the emission-site contract.
    let name = e
        .fields
        .iter()
        .find(|f| f.key == "component-name")
        .expect("component-name field must be present");
    assert_eq!(name.value, "demo");
    let sha = e
        .fields
        .iter()
        .find(|f| f.key == "component-sha256")
        .expect("component-sha256 field must be present");
    assert_eq!(sha.value.len(), 64, "sha256 hex is 64 chars");
    assert!(
        sha.value.chars().all(|c| c.is_ascii_hexdigit()),
        "hex only: {}",
        sha.value,
    );
    let lane = e
        .fields
        .iter()
        .find(|f| f.key == "lane")
        .expect("lane field must be present");
    assert_eq!(lane.value, "native", "real compile lands on native lane");
}

#[test]
fn load_failure_emits_failure_audit_event() {
    // Slice-B loader rejects 3-byte garbage at
    // `Component::from_binary` — maps to
    // `ProcedureError::InvalidArgument` and must record an
    // `Outcome::Failure` audit event (NOT Denied — a bad-bytes
    // rejection is a system failure, not a policy denial).
    let (sink, cm) = make_manager_with_audit();
    let b64 =
        base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
    let err = cm
        .invoke(
            "load",
            &[
                Value::String("bad".into()),
                Value::String(b64),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect_err("garbage must not compile");
    assert!(matches!(err, ProcedureError::InvalidArgument(_)), "{err:?}");

    let events = sink.events();
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.component.load");
    assert_eq!(e.action, "load-component");
    assert_eq!(
        e.outcome,
        Outcome::Failure,
        "compile failure is a system Failure, not a Denied — \
         capability denial is a distinct outcome per ADR-0016",
    );
    assert_eq!(e.subject.as_deref(), Some("test-principal"));
    // No component-id was assigned; resource shape references the
    // attempted name so auditors can still pivot on the target.
    assert_eq!(
        e.resource.as_deref(),
        Some("component:name=bad"),
    );
    let name = e
        .fields
        .iter()
        .find(|f| f.key == "component-name")
        .expect("component-name field must be present");
    assert_eq!(name.value, "bad");
    assert!(
        e.fields.iter().any(|f| f.key == "error"),
        "failure event must carry an `error` field",
    );
}

#[test]
fn unload_success_emits_remove_audit_event() {
    let (sink, cm) = make_manager_with_audit();
    // Load first so `unload` has a target — clear the sink after
    // load so we assert only on the remove event.
    let out = cm
        .invoke(
            "load",
            &[
                Value::String("demo".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load");
    let component_id = match out {
        ProcedureResult::Rows(rows) => match &rows[0] {
            Value::String(s) => s.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    sink.0.lock().unwrap().clear();

    cm.invoke("unload", &[Value::String(component_id.clone())], &ctx(None))
        .expect("unload");

    let events = sink.events();
    assert_eq!(events.len(), 1, "one audit event per successful unload");
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.component.remove");
    assert_eq!(e.action, "remove-component");
    assert_eq!(e.outcome, Outcome::Success);
    assert_eq!(e.subject.as_deref(), Some("test-principal"));
    assert_eq!(
        e.resource.as_deref(),
        Some(format!("component:{component_id}").as_str()),
    );
    let cid = e
        .fields
        .iter()
        .find(|f| f.key == "component-id")
        .expect("component-id field must be present");
    assert_eq!(cid.value, component_id);
}

#[test]
fn unload_not_found_emits_failure_audit_event() {
    let (sink, cm) = make_manager_with_audit();
    let bogus = Uuid::now_v7().to_string();
    let err = cm
        .invoke("unload", &[Value::String(bogus.clone())], &ctx(None))
        .expect_err("must reject dangling unload");
    assert_eq!(err, ProcedureError::NotFound, "got {err:?}");

    let events = sink.events();
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.component.remove");
    assert_eq!(e.action, "remove-component");
    assert_eq!(
        e.outcome,
        Outcome::Failure,
        "NotFound from the registry is a system Failure, not a Denied",
    );
    assert_eq!(e.resource.as_deref(), Some(format!("component:{bogus}").as_str()));
    assert!(
        e.fields.iter().any(|f| f.key == "error"),
        "failure event must carry an `error` field",
    );
}

#[test]
fn instantiate_success_emits_expected_audit_event() {
    // ADR-0016 instance-lifecycle emission — the happy path
    // `wasmos.components.instance.create` event carries subject =
    // caller principal, resource = `instance:<id>`, and a
    // `component-id` field so auditors can pivot on either the
    // instance identity or the parent component.
    let (sink, cm) = make_manager_with_audit();
    // Load a component first so instantiate has a target; clear
    // the sink after load so we only see the instantiate event.
    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("demo".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load");
    let component_id = match load_out {
        ProcedureResult::Rows(rows) => match &rows[0] {
            Value::String(s) => s.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    sink.0.lock().unwrap().clear();

    let inst_out = cm
        .invoke(
            "instantiate",
            &[Value::String(component_id.clone()), Value::String("{}".into())],
            &ctx(None),
        )
        .expect("instantiate");
    let instance_id = match inst_out {
        ProcedureResult::Rows(rows) => match &rows[0] {
            Value::String(s) => s.clone(),
            other => panic!("expected string handle, got {other:?}"),
        },
        other => panic!("expected Rows, got {other:?}"),
    };

    let events = sink.events();
    assert_eq!(
        events.len(),
        1,
        "one audit event per successful instantiate call",
    );
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.instance.create");
    assert_eq!(e.action, "instantiate-component");
    assert_eq!(e.outcome, Outcome::Success);
    assert_eq!(e.subject.as_deref(), Some("test-principal"));
    assert_eq!(
        e.resource.as_deref(),
        Some(format!("instance:{instance_id}").as_str()),
        "resource must be `instance:{{id}}`",
    );
    let cid_field = e
        .fields
        .iter()
        .find(|f| f.key == "component-id")
        .expect("component-id field must be present");
    assert_eq!(cid_field.value, component_id);
}

#[test]
fn instantiate_unknown_component_emits_failure_audit_event() {
    // Instance-lifecycle failure path — unknown component_id
    // surfaces `ProcedureError::NotFound`, which must record an
    // `Outcome::Failure` event referencing the attempted
    // component-id (no instance was assigned).
    let (sink, cm) = make_manager_with_audit();
    let bogus = Uuid::now_v7().to_string();
    let err = cm
        .invoke(
            "instantiate",
            &[Value::String(bogus.clone()), Value::String("{}".into())],
            &ctx(None),
        )
        .expect_err("unknown component must reject");
    assert_eq!(err, ProcedureError::NotFound, "got {err:?}");

    let events = sink.events();
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.instance.create");
    assert_eq!(e.action, "instantiate-component");
    assert_eq!(
        e.outcome,
        Outcome::Failure,
        "NotFound is a system Failure, not a Denied — capability \
         denial is a distinct outcome per ADR-0016",
    );
    assert_eq!(e.subject.as_deref(), Some("test-principal"));
    assert_eq!(
        e.resource.as_deref(),
        Some(format!("component:{bogus}").as_str()),
        "failure references the attempted component-id since no \
         instance was assigned",
    );
    assert!(
        e.fields.iter().any(|f| f.key == "error"),
        "failure event must carry an `error` field",
    );
}

#[test]
fn stop_success_emits_expected_audit_event() {
    // ADR-0016 instance-lifecycle emission — the happy path
    // `wasmos.components.instance.stop` event carries subject =
    // caller principal and resource = `instance:<id>`. No
    // `component-id` field on stop (the ADR-0018 pivot is on
    // instance identity, not parent) matching the recipe in the
    // follow-up task.
    let (sink, cm) = make_manager_with_audit();
    // Load + instantiate to get a live instance-id, then clear
    // the sink so we only observe the stop event.
    let load_out = cm
        .invoke(
            "load",
            &[
                Value::String("demo".into()),
                Value::String(tiny_component_b64()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("load");
    let cid = match load_out {
        ProcedureResult::Rows(rows) => match &rows[0] {
            Value::String(s) => s.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    let inst_out = cm
        .invoke(
            "instantiate",
            &[Value::String(cid), Value::String("{}".into())],
            &ctx(None),
        )
        .expect("instantiate");
    let iid = match inst_out {
        ProcedureResult::Rows(rows) => match &rows[0] {
            Value::String(s) => s.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    sink.0.lock().unwrap().clear();

    cm.invoke("stop", &[Value::String(iid.clone())], &ctx(None))
        .expect("stop");

    let events = sink.events();
    assert_eq!(events.len(), 1, "one audit event per successful stop");
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.instance.stop");
    assert_eq!(e.action, "stop-instance");
    assert_eq!(e.outcome, Outcome::Success);
    assert_eq!(e.subject.as_deref(), Some("test-principal"));
    assert_eq!(
        e.resource.as_deref(),
        Some(format!("instance:{iid}").as_str()),
    );
}

#[test]
fn stop_not_found_emits_failure_audit_event() {
    // Instance-lifecycle failure path — unknown instance-id
    // surfaces `ProcedureError::NotFound`, which must record an
    // `Outcome::Failure` event referencing the attempted
    // instance-id.
    let (sink, cm) = make_manager_with_audit();
    let bogus = Uuid::now_v7().to_string();
    let err = cm
        .invoke("stop", &[Value::String(bogus.clone())], &ctx(None))
        .expect_err("must reject dangling stop");
    assert_eq!(err, ProcedureError::NotFound, "got {err:?}");

    let events = sink.events();
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.instance.stop");
    assert_eq!(e.action, "stop-instance");
    assert_eq!(
        e.outcome,
        Outcome::Failure,
        "NotFound is a system Failure, not a Denied",
    );
    assert_eq!(
        e.resource.as_deref(),
        Some(format!("instance:{bogus}").as_str()),
    );
    assert!(
        e.fields.iter().any(|f| f.key == "error"),
        "failure event must carry an `error` field",
    );
}

#[test]
fn list_invocation_emits_zero_audit_events() {
    // Regression guard: `list` (and `instances`) are read-only.
    // If a future change starts emitting for them, this test
    // fails at authorship time — matches the "err on NOT
    // emitting" rule in the emission-site contract.
    let (sink, cm) = make_manager_with_audit();
    let _ = cm.invoke("list", &[], &ctx(None)).expect("list");
    let _ = cm.invoke("instances", &[], &ctx(None)).expect("instances");
    assert!(
        sink.events().is_empty(),
        "read-only procedures must NOT emit audit events; got {:?}",
        sink.events(),
    );
}

// -----------------------------------------------------------------
// Metrics emission — ADR-0016 companion. The `Denied` arm is
// unreachable today (ADR-0010 §Central capability enforcement is
// permissive), so these tests exercise `maybe_bump_denied` as a
// standalone unit — the wiring at every handler's Err(mapped)
// branch is a straight call through this helper, so verifying
// the helper covers every consumer site.
// -----------------------------------------------------------------

use wasmos_metrics::{DenialCounter as _, DenialKey};

#[derive(Debug, Default)]
struct RecorderCounter(std::sync::Mutex<Vec<DenialKey>>);

impl wasmos_metrics::DenialCounter for RecorderCounter {
    fn bump(&self, key: DenialKey) {
        self.0.lock().unwrap().push(key);
    }
}

impl RecorderCounter {
    fn keys(&self) -> Vec<DenialKey> {
        self.0.lock().unwrap().clone()
    }
}

fn make_manager_with_metrics(
    counter: Arc<RecorderCounter>,
    tenant: &str,
) -> ComponentManager<()> {
    ComponentManager::<()>::new(Config::default())
        .expect("engine construction infallible in practice")
        .with_metrics(
            counter as Arc<dyn wasmos_metrics::DenialCounter>,
            tenant,
        )
}

#[test]
fn maybe_bump_denied_emits_on_unauthorized_with_expected_key() {
    let counter = Arc::new(RecorderCounter::default());
    let cm = make_manager_with_metrics(Arc::clone(&counter), "acme-prod");
    // Simulate the branch: an Unauthorized error flowing through
    // one of the four handler emission sites.
    maybe_bump_denied(&cm, "load", &ProcedureError::Unauthorized);
    maybe_bump_denied(&cm, "unload", &ProcedureError::Unauthorized);
    maybe_bump_denied(&cm, "instantiate", &ProcedureError::Unauthorized);
    maybe_bump_denied(&cm, "stop", &ProcedureError::Unauthorized);

    let keys = counter.keys();
    assert_eq!(keys.len(), 4, "one bump per denied handler call");
    let kinds: Vec<&str> = keys.iter().map(|k| k.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "wasmos.components.load.denied",
            "wasmos.components.unload.denied",
            "wasmos.components.instantiate.denied",
            "wasmos.components.stop.denied",
        ],
    );
    // Tenant threads through unchanged.
    for k in &keys {
        assert_eq!(k.tenant, "acme-prod");
    }
    // Capability strings match the ADR-0012 grammar declared on
    // each handler's ProcedureDefinition.
    let caps: Vec<&str> = keys.iter().map(|k| k.capability.as_str()).collect();
    assert_eq!(
        caps,
        vec![
            "wasmos:component-manager/load",
            "wasmos:component-manager/unload",
            "wasmos:component-manager/instantiate",
            "wasmos:component-manager/stop",
        ],
    );
    // subject_kind is None — the CM does not have a typed
    // principal-kind on `InvocationContext.principal` today.
    for k in &keys {
        assert!(k.subject_kind.is_none());
    }
}

#[test]
fn maybe_bump_denied_is_noop_on_non_unauthorized_errors() {
    // Regression guard: dashboards track policy denials only.
    // Every other ProcedureError variant is a system failure and
    // must NOT bump the counter (mirrors the audit-side's
    // `Outcome::Failure` vs `Outcome::Denied` split).
    let counter = Arc::new(RecorderCounter::default());
    let cm = make_manager_with_metrics(Arc::clone(&counter), "default");
    maybe_bump_denied(&cm, "load", &ProcedureError::NotFound);
    maybe_bump_denied(&cm, "unload", &ProcedureError::InvalidArgument("x".into()));
    maybe_bump_denied(&cm, "instantiate", &ProcedureError::Conflict("x".into()));
    maybe_bump_denied(&cm, "stop", &ProcedureError::Internal("x".into()));
    assert!(
        counter.keys().is_empty(),
        "non-Unauthorized errors must NOT bump; got {:?}",
        counter.keys(),
    );
}

#[test]
fn handler_load_bad_bytes_does_not_bump_denial_counter() {
    // End-to-end guard on the actual handler emission site: the
    // load handler's error branch fires for a bad-bytes compile
    // failure (InvalidArgument), which routes to Outcome::Failure
    // on the audit side and MUST NOT bump the denial counter.
    // This proves the emission-site guard runs, not just the
    // helper.
    let counter = Arc::new(RecorderCounter::default());
    let cm = make_manager_with_metrics(Arc::clone(&counter), "default");
    let b64 =
        base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
    let err = cm
        .invoke(
            "load",
            &[
                Value::String("bad".into()),
                Value::String(b64),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect_err("garbage must not compile");
    assert!(matches!(err, ProcedureError::InvalidArgument(_)));
    assert!(
        counter.keys().is_empty(),
        "compile-failure error must NOT bump denial counter; got {:?}",
        counter.keys(),
    );
}

// -----------------------------------------------------------------
// Denial-arm wiring — TODO(audit-denial-emission) coverage.
//
// The `emit_load_failure` helper is the shared exit point for
// every `handle_load` failure. Its `Outcome::Denied` branch is
// unreachable in production today because no code path returns
// `ProcedureError::Unauthorized` from the loader — that requires
// handler-internal enforcement, a follow-up to the S7 central
// enforcement flip. See the helper's doc-comment
// `TODO(audit-denial-emission)` for the two-layer distinction.
//
// Unit-testing the helper today (rather than waiting for the
// future enforcement follow-up to make the branch reachable
// through invoke()) proves the wiring is correct BEFORE it
// activates. If a future refactor breaks the mapping (e.g.
// routes Unauthorized to Failure by accident), this test
// catches the regression at authorship time.
//
// The sibling integration test in
// `tests/component_manager_shadow_denial.rs` covers the OTHER
// layer — the SqlService-layer shadow-denied emission that
// fires TODAY for CALLs targeting component-manager procedures
// under the enforce=false + shadow_enforce=true default.
// -----------------------------------------------------------------

/// Build a manager wired with BOTH a recorder audit sink AND a
/// recorder denial counter, so the denial-arm wiring test can
/// observe both effects in one shot.
fn make_manager_with_audit_and_metrics(
    sink: Arc<RecorderSink>,
    counter: Arc<RecorderCounter>,
    tenant: &str,
) -> ComponentManager<()> {
    ComponentManager::<()>::new_with_audit(
        Config::default(),
        Arc::clone(&sink) as Arc<dyn AuditSink>,
    )
    .expect("engine construction infallible in practice")
    .with_metrics(
        counter as Arc<dyn wasmos_metrics::DenialCounter>,
        tenant,
    )
}

#[test]
fn emit_load_failure_denied_outcome_routes_to_denied_and_bumps() {
    // Directly synthesize the `Unauthorized` return the loader
    // would produce IF handler-internal enforcement were live,
    // and assert the shared failure emitter routes it to
    // `Outcome::Denied` on the audit stream AND bumps the
    // aggregate denial counter under the load-arm key.
    //
    // This is the entire wiring the `Denied` arm relies on;
    // covered here today so an accidental regression (e.g.
    // routing Unauthorized to Failure, or forgetting the
    // counter bump on the denied branch) fails a test rather
    // than shipping silently until the enforcement flip lands.
    let sink = Arc::new(RecorderSink::default());
    let counter = Arc::new(RecorderCounter::default());
    let cm = make_manager_with_audit_and_metrics(
        Arc::clone(&sink),
        Arc::clone(&counter),
        "acme-prod",
    );

    emit_load_failure(
        &cm,
        &ctx(None),
        "acme-widget",
        &ProcedureError::Unauthorized,
    );

    // Audit side: one event, `Outcome::Denied`, load-component
    // shape, resource references the attempted name.
    let events = sink.events();
    assert_eq!(events.len(), 1, "one audit event per denied load-attempt");
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.components.component.load");
    assert_eq!(e.action, "load-component");
    assert_eq!(
        e.outcome,
        Outcome::Denied,
        "Unauthorized MUST route to Denied — policy denial is \
         distinct from system failure per ADR-0016 §Field conventions",
    );
    assert_eq!(e.subject.as_deref(), Some("test-principal"));
    assert_eq!(
        e.resource.as_deref(),
        Some("component:name=acme-widget"),
        "no component-id on failure ⇒ resource pivots on name",
    );
    let name = e
        .fields
        .iter()
        .find(|f| f.key == "component-name")
        .expect("component-name field");
    assert_eq!(name.value, "acme-widget");
    assert!(
        e.fields.iter().any(|f| f.key == "error"),
        "denied event must still carry an `error` field",
    );

    // Metrics side: one bump, load-arm key, tenant threads.
    let keys = counter.keys();
    assert_eq!(keys.len(), 1, "Unauthorized ⇒ exactly one counter bump");
    assert_eq!(keys[0].kind, "wasmos.components.load.denied");
    assert_eq!(keys[0].tenant, "acme-prod");
    assert_eq!(keys[0].capability, "wasmos:component-manager/load");
    assert!(keys[0].subject_kind.is_none());
}

#[test]
fn emit_load_failure_non_unauthorized_still_routes_to_failure() {
    // Guard the other arm: a plain InvalidArgument (the shape
    // real loader failures produce today via `loader_err`)
    // routes to `Outcome::Failure` and does NOT bump the
    // denial counter. Mirrors the split the `Denied` arm test
    // above pins, from the opposite side.
    let sink = Arc::new(RecorderSink::default());
    let counter = Arc::new(RecorderCounter::default());
    let cm = make_manager_with_audit_and_metrics(
        Arc::clone(&sink),
        Arc::clone(&counter),
        "acme-prod",
    );

    emit_load_failure(
        &cm,
        &ctx(None),
        "acme-widget",
        &ProcedureError::InvalidArgument("bad bytes".into()),
    );

    let events = sink.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].outcome, Outcome::Failure);
    assert!(
        counter.keys().is_empty(),
        "non-Unauthorized ⇒ zero denial bumps; got {:?}",
        counter.keys(),
    );
}
