//! Smoke test for the `wasmos:host/kv`, `wasmos:continuity/substrate`
//! and `wasmos:continuity/kv` host implementations.
//!
//! Bypasses the wasmtime component boundary and calls the generated
//! `Host` trait methods directly on a `HostState + ContinuityCtx +
//! HostKvCtx` triple. The task's spec explicitly accepts this path
//! over building a fresh test component from scratch — construction
//! of a component that imports these interfaces would require a
//! separate WIT world declaration + a cargo-component build step,
//! neither of which is landed on this branch. Direct trait invocation
//! still exercises every conversion, error-mapping, and delegation
//! path this crate is responsible for.
//!
//! What this test checks:
//!
//! * `ContinuityCtx::bootstrap` starts at [`Generation::zero`] and
//!   the fence is `Active` (verify-active returns `Ok(gen 0)`).
//! * `substrate.emit-audit-event` round-trips a WIT
//!   `continuity-event` back into the Rust `ContinuityEvent` on the
//!   `VecAuditSink`.
//! * `wasmos:continuity/kv.create-namespace` + `apply` route through
//!   `KvResourceProfile` and record the expected `committed` outcome.
//! * `wasmos:host/kv.put` + `get` + `lookup-op` round-trip through the
//!   underlying `KvStore` and produce matching WIT-side outcomes.
//! * Calling any continuity op on a `HostState` without a
//!   `ContinuityCtx` returns an `internal` error rather than trapping.

use wasm_continuity::{ContinuityEvent, Generation, WorkloadId};
use wasmos_runtime::continuity::{
    wasmos::continuity::{kv as continuity_kv_wit, substrate as substrate_wit, types as types_wit},
    ContinuityCtx,
};
use wasmos_runtime::host_kv::kv_wit as host_kv_wit;
use wasmos_runtime::internal::HostState;

fn wit_workload_id(w: WorkloadId) -> types_wit::WorkloadId {
    let bytes = *w.as_uuid().as_bytes();
    let high = u64::from_be_bytes(bytes[..8].try_into().unwrap());
    let low = u64::from_be_bytes(bytes[8..].try_into().unwrap());
    types_wit::WorkloadId { high, low }
}

#[test]
fn verify_active_reports_generation_zero_after_bootstrap() {
    let workload = WorkloadId::new();
    let ctx = ContinuityCtx::bootstrap(workload);
    let mut host = HostState::new().with_continuity(ctx);

    // Simplified WIT return: `verify-active` now returns u64 where
    // 0 = not-active and non-zero = raw generation + 1 (the host
    // offsets by 1 so a bootstrapped generation value of 0 is
    // distinguishable from the fault sentinel). See
    // `wit/deps/wasmos-continuity/substrate.wit` for the wasm-cm
    // limitation motivating the collapse.
    let vg = <HostState as substrate_wit::Host>::verify_active(&mut host);
    assert_ne!(vg, 0, "bootstrapped ctx must report as active");
    assert_eq!(vg - 1, Generation::zero().get());
}

#[test]
fn emit_audit_event_round_trips_a_freeze_requested_variant() {
    let workload = WorkloadId::new();
    let ctx = ContinuityCtx::bootstrap(workload);
    let audit = ctx.audit.clone();
    let mut host = HostState::new().with_continuity(ctx);

    let wit_event = types_wit::ContinuityEvent::FreezeRequested(types_wit::FreezeRequestedEvent {
        workload_id: wit_workload_id(workload),
        source_generation: types_wit::Generation { value: 7 },
        reason: Some("test".into()),
    });
    <HostState as substrate_wit::Host>::emit_audit_event(&mut host, wit_event);

    let events = audit.events();
    assert_eq!(events.len(), 1);
    match &events[0] {
        ContinuityEvent::FreezeRequested {
            workload_id,
            source_generation,
            reason,
        } => {
            assert_eq!(*workload_id, workload);
            assert_eq!(*source_generation, Generation::new(7));
            assert_eq!(reason.as_deref(), Some("test"));
        }
        other => panic!("expected FreezeRequested, got {other:?}"),
    }
}

#[test]
fn continuity_kv_create_and_apply_route_through_the_profile() {
    let workload = WorkloadId::new();
    let ctx = ContinuityCtx::bootstrap(workload);
    let mut host = HostState::new().with_continuity(ctx);

    // Simplified WIT returns: `create-namespace`/`apply`/`lookup-op`
    // now return `u32` status codes. See
    // `wit/deps/wasmos-continuity/kv.wit` for the wasm-cm limitation
    // motivating the collapse and the exact code semantics.
    //
    //   create-namespace: 0 = ok, 1 = unknown-namespace, 2 = internal.
    //   apply:            0 = Committed, 1 = Rejected, 2 = Uncertain,
    //                     3 = error.
    //   lookup-op:        0 = none, 1 = Committed, 2 = Rejected,
    //                     3 = Uncertain.
    //
    // LOSSY: the `Committed.previous` byte payload is dropped from
    // the WIT return (the counter workload does not read it). Older
    // shape assertions on `c.previous == None` are replaced with a
    // code-level assertion here.

    let cn = <HostState as continuity_kv_wit::Host>::create_namespace(&mut host, "ns".into());
    assert_eq!(cn, 0, "create-namespace: expected OK status, got {cn}");

    let apply_status = <HostState as continuity_kv_wit::Host>::apply(
        &mut host,
        continuity_kv_wit::KvOp {
            id: "op-1".into(),
            idempotency_key: Some("idem-1".into()),
            kind: continuity_kv_wit::KvOpKind::Put(continuity_kv_wit::KvPutArgs {
                namespace: "ns".into(),
                key: "k".into(),
                value: b"v".to_vec(),
            }),
        },
    );
    assert_eq!(
        apply_status, 0,
        "apply on a declared namespace expected Committed (0), got {apply_status}"
    );

    // Post-apply the journal knows the op happened — critical for
    // reconcile_effect across the WIT boundary. The `Committed`
    // status is `1` in `lookup-op` (0 is reserved for `none`, see the
    // WIT).
    let looked = <HostState as continuity_kv_wit::Host>::lookup_op(&mut host, "op-1".into());
    assert_eq!(
        looked, 1,
        "lookup-op on a journalled op expected Committed (1), got {looked}"
    );

    // Absent op returns 0 (none).
    let missing = <HostState as continuity_kv_wit::Host>::lookup_op(&mut host, "never-seen".into());
    assert_eq!(missing, 0, "lookup-op on an unknown id expected none (0)");
}

#[test]
fn host_kv_put_get_lookup_op_round_trip() {
    let mut host = HostState::new().with_default_host_kv();

    <HostState as host_kv_wit::Host>::create_namespace(&mut host, "ns".into())
        .expect("host-kv create-namespace should succeed");

    // First put — previous MUST be None.
    let put = <HostState as host_kv_wit::Host>::put(
        &mut host,
        "ns".into(),
        "k".into(),
        b"v1".to_vec(),
        "op-1".into(),
        None,
    )
    .expect("put should succeed");
    match put {
        host_kv_wit::KvOpOutcome::Committed(c) => assert_eq!(c.previous, None),
        other => panic!("expected Committed(none), got {other:?}"),
    }

    // Get — previous MUST be Some(b"v1").
    let got = <HostState as host_kv_wit::Host>::get(
        &mut host,
        "ns".into(),
        "k".into(),
        "op-2".into(),
        None,
    )
    .expect("get should succeed");
    match got {
        host_kv_wit::KvOpOutcome::Committed(c) => {
            assert_eq!(c.previous.as_deref(), Some(&b"v1"[..]))
        }
        other => panic!("expected Committed(some), got {other:?}"),
    }

    // Lookup — journal MUST have recorded op-1.
    let looked = <HostState as host_kv_wit::Host>::lookup_op(&mut host, "op-1".into())
        .expect("op-1 must be in the journal");
    match looked {
        host_kv_wit::KvOpOutcome::Committed(c) => assert_eq!(c.previous, None),
        other => panic!("expected Committed(none), got {other:?}"),
    }
}

#[test]
fn continuity_ops_without_ctx_return_internal_error() {
    let mut host = HostState::new();

    // Under the simplified WIT returns, "missing ctx" collapses into
    // the same fault sentinel as any other continuity failure:
    //   verify-active                        -> 0 (not-active)
    //   continuity/kv.create-namespace       -> 2 (internal)
    // See the WIT file headers for the wasm-cm limitation.
    let vg = <HostState as substrate_wit::Host>::verify_active(&mut host);
    assert_eq!(
        vg, 0,
        "verify-active without ctx must be the fault sentinel"
    );

    let cn = <HostState as continuity_kv_wit::Host>::create_namespace(&mut host, "ns".into());
    assert_eq!(
        cn, 2,
        "continuity/kv.create-namespace without ctx must be Internal (2)"
    );

    // host_kv still has its rich error return — DO NOT modify.
    let err = <HostState as host_kv_wit::Host>::create_namespace(&mut host, "ns".into())
        .expect_err("host_kv.create-namespace without HostKvCtx should error");
    match err {
        host_kv_wit::KvError::Internal(msg) => assert!(msg.contains("HostKvCtx")),
        other => panic!("expected Internal, got {other:?}"),
    }
}
