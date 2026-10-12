//! Phase 2 Rust-only acceptance for the generic native driver.
//!
//! All 7 gates exercised against the live `wasmos-sqlite` service.
//! The native driver is service-agnostic — SQLite is picked as a
//! realistic WIT with resources, records, variants, and results.
//!
//! What this test proves and what it does NOT:
//! - **Proves**: that `wit-js-bindgen`-shaped `(iface#method, frame)`
//!   invocations resolve through the EXISTING `HostImports::get` +
//!   `HostCall::call` path, including the `AuthorizedHostCall`
//!   decorator from Phase 1.
//! - **Does NOT prove**: that the generated JavaScript ACTUALLY
//!   EXECUTES against this driver. Running the generated `.mjs`
//!   requires a JS runtime (Node); the compatibility proof here is
//!   wire-level (byte-frame codec identity) + dispatch-level
//!   (handler + resource table mechanics), not end-to-end.
//!
//! Keep that distinction explicit — the next phase is the Mohabi
//! connection, which is where the JS runtime enters.

use std::sync::Arc;

use wasmcm_cmhost_wasmos::native_driver::{
    DriverError, ImportBinding, NativeDriver,
};
use wasmcm_value_codec::{encode_frame, decode_frame, ComponentValue, ResourceHandle};

use wasmos_runtime_api::{
    context::ExecutionContext,
    host_imports::{HostCall, HostCallContext, HostCallCtxImpl},
    policy::CapabilityPolicy,
    value::Value,
    wasi::WasiEnvironment,
    RuntimeResult,
    RuntimeError,
    ServiceRegistry,
};
use wasmos_sqlite::{SqliteBackend, SqliteConfig, SqliteService};

const SQLITE_IFACE: &str = "wasmos:sqlite/session@1.0.0";

// --- Test-local "ctx impl" that stands in for the adapter's own
// --- HostCallCtxImpl. We don't need its resource-allocation body
// --- for this slice (SqliteHost's methods allocate reps internally
// --- and return them as Value::Resource); the context exists so
// --- `HostCall::call` has a non-null `cx` to receive.
struct NoopCtxImpl;

impl HostCallCtxImpl for NoopCtxImpl {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        // Minimal shim — mint a Value::Resource with the test driver's
        // store id. The SqliteHost tests do NOT call this path for
        // Phase 2 (handles are minted by the service itself), but a
        // trait impl must exist.
        Ok(Value::Resource {
            store_id: 0xDEAD_BEEF_CAFE_BABE,
            handle_id: rep as u64,
        })
    }

    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        match value {
            Value::Resource { handle_id, .. } => Ok(*handle_id as u32),
            other => Err(RuntimeError::msg(format!(
                "resource_rep: expected Value::Resource, got {other:?}"
            ))),
        }
    }

    fn new_host_stream(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _iter: Box<
            dyn Iterator<Item = std::result::Result<Value, RuntimeError>> + Send + 'static,
        >,
    ) -> RuntimeResult<Value> {
        Err(RuntimeError::msg(
            "NoopCtxImpl: new_host_stream not implemented for Phase 2 driver tests",
        ))
    }
}

// --- Helpers to drive the codec from the test side -------------------

fn pack(values: &[ComponentValue]) -> Vec<u8> {
    encode_frame(values)
}

fn unpack(bytes: &[u8]) -> Vec<ComponentValue> {
    decode_frame(bytes).expect("decode frame")
}

// --- Policy: deny mutating SQL, allow reads --------------------------
struct ReadOnlySqlOnly;
fn is_read_only_sql(sql: &str) -> bool {
    let s = sql.trim_start().to_ascii_lowercase();
    s.starts_with("select") || s.starts_with("explain") || s.starts_with("with")
}
impl CapabilityPolicy for ReadOnlySqlOnly {
    fn authorize(
        &self,
        _ctx: &HostCallContext<'_>,
        _iface: &str,
        method: &str,
        args: &[Value],
    ) -> RuntimeResult<()> {
        if method == "[method]connection.execute" || method == "[method]transaction.execute" {
            let Some(Value::String(sql)) = args.get(1) else {
                return Err(RuntimeError::msg(
                    "ReadOnlySqlOnly: expected string sql at args[1]",
                ));
            };
            if !is_read_only_sql(sql) {
                return Err(RuntimeError::msg(format!(
                    "ReadOnlySqlOnly: mutating SQL denied: {sql:?}"
                )));
            }
        }
        Ok(())
    }
}

// --- Gate 1 + 2: Dispatch + round-trip -------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gate_1_2_dispatch_and_roundtrip() {
    let driver = NativeDriver::new();
    let component = driver.parse_component_host_backed(SQLITE_IFACE).unwrap();
    let provider = driver.register_host_provider(SQLITE_IFACE, 1).unwrap();
    driver.register_router(provider).unwrap();
    let instance = driver
        .instantiate_with_imports(
            component,
            &[ImportBinding {
                interface_name: SQLITE_IFACE.into(),
                provider_handle: provider,
            }],
        )
        .unwrap();

    let registry = ServiceRegistry::new()
        .register(SqliteService::open(&SqliteConfig::in_memory()).unwrap());
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .unwrap();
    let mut inner = NoopCtxImpl;
    let mut cx = HostCallContext::new(&mut inner);

    // sqlite:session.open() returns result<database, database-error>.
    let out = driver
        .call_export(&ctx, &mut cx, instance, &format!("{SQLITE_IFACE}#open"), &pack(&[]))
        .await
        .expect("open");
    let decoded = unpack(&out);
    assert_eq!(decoded.len(), 1, "expected 1 return value");
    match &decoded[0] {
        ComponentValue::Result(Ok(Some(boxed))) => match **boxed {
            ComponentValue::Own(ResourceHandle(_)) => eprintln!("Gate 1+2 OK: got Own(database handle)"),
            ref other => panic!("expected Own handle, got {:?}", other.kind_str()),
        },
        other => panic!("expected Result::Ok, got {other:?}"),
    }
}

// --- Gate 3: Resource create → method → drop, stale handle fails ----
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gate_3_resource_lifecycle_stale_rejected() {
    let driver = NativeDriver::new();
    let component = driver.parse_component_host_backed(SQLITE_IFACE).unwrap();
    let provider = driver.register_host_provider(SQLITE_IFACE, 1).unwrap();
    let instance = driver
        .instantiate_with_imports(
            component,
            &[ImportBinding {
                interface_name: SQLITE_IFACE.into(),
                provider_handle: provider,
            }],
        )
        .unwrap();

    let registry = ServiceRegistry::new()
        .register(SqliteService::open(&SqliteConfig::in_memory()).unwrap());
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .unwrap();
    let mut inner = NoopCtxImpl;
    let mut cx = HostCallContext::new(&mut inner);

    // open → database handle
    let out = driver
        .call_export(&ctx, &mut cx, instance, &format!("{SQLITE_IFACE}#open"), &pack(&[]))
        .await
        .unwrap();
    let db_h = match unpack(&out).into_iter().next().unwrap() {
        ComponentValue::Result(Ok(Some(b))) => match *b {
            ComponentValue::Own(ResourceHandle(h)) => h,
            _ => panic!(),
        },
        _ => panic!(),
    };

    // Drop the handle via [resource-drop]database
    driver
        .call_export(
            &ctx,
            &mut cx,
            instance,
            &format!("{SQLITE_IFACE}#[resource-drop]database"),
            &pack(&[ComponentValue::Own(ResourceHandle(db_h))]),
        )
        .await
        .expect("drop database");
    eprintln!("Gate 3 (drop): database {db_h} dropped");

    // Attempting to USE the stale handle: database.connect(db_h)
    let err = driver
        .call_export(
            &ctx,
            &mut cx,
            instance,
            &format!("{SQLITE_IFACE}#[method]database.connect"),
            &pack(&[ComponentValue::Own(ResourceHandle(db_h))]),
        )
        .await
        .expect_err("stale handle must be rejected");
    assert!(
        matches!(err, DriverError::UnknownResource { .. }),
        "expected UnknownResource, got {err:?}"
    );
    eprintln!("Gate 3 (stale): rejected with {err:?}");
}

// --- Gate 4: Cross-instance handles rejected -------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gate_4_cross_instance_isolation() {
    let driver = NativeDriver::new();
    let component = driver.parse_component_host_backed(SQLITE_IFACE).unwrap();
    let provider = driver.register_host_provider(SQLITE_IFACE, 1).unwrap();

    let inst_a = driver
        .instantiate_with_imports(
            component,
            &[ImportBinding {
                interface_name: SQLITE_IFACE.into(),
                provider_handle: provider,
            }],
        )
        .unwrap();
    let inst_b = driver
        .instantiate_with_imports(
            component,
            &[ImportBinding {
                interface_name: SQLITE_IFACE.into(),
                provider_handle: provider,
            }],
        )
        .unwrap();

    let registry = ServiceRegistry::new()
        .register(SqliteService::open(&SqliteConfig::in_memory()).unwrap());
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .unwrap();
    let mut inner = NoopCtxImpl;
    let mut cx = HostCallContext::new(&mut inner);

    // A opens a database → A's guest_resources has a handle
    let out = driver
        .call_export(&ctx, &mut cx, inst_a, &format!("{SQLITE_IFACE}#open"), &pack(&[]))
        .await
        .unwrap();
    let a_h = match unpack(&out).into_iter().next().unwrap() {
        ComponentValue::Result(Ok(Some(b))) => match *b {
            ComponentValue::Own(ResourceHandle(h)) => h,
            _ => panic!(),
        },
        _ => panic!(),
    };

    // B tries to use A's handle. UnknownResource on B's map.
    let err = driver
        .call_export(
            &ctx,
            &mut cx,
            inst_b,
            &format!("{SQLITE_IFACE}#[method]database.connect"),
            &pack(&[ComponentValue::Own(ResourceHandle(a_h))]),
        )
        .await
        .expect_err("cross-instance handle must be rejected");
    assert!(
        matches!(err, DriverError::UnknownResource { .. }),
        "expected UnknownResource, got {err:?}"
    );
    eprintln!("Gate 4: cross-instance handle rejected with {err:?}");
}

// --- Gate 5: Authority denial + no mutation --------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gate_5_authorized_denial_no_mutation() {
    let driver = NativeDriver::new();
    let component = driver.parse_component_host_backed(SQLITE_IFACE).unwrap();
    let provider = driver.register_host_provider(SQLITE_IFACE, 1).unwrap();
    let instance = driver
        .instantiate_with_imports(
            component,
            &[ImportBinding {
                interface_name: SQLITE_IFACE.into(),
                provider_handle: provider,
            }],
        )
        .unwrap();

    // Shared backend so we can verify "no mutation" after denial.
    let backend = Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).unwrap());
    let registry = ServiceRegistry::new().register(SqliteService::new(backend.clone()));
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .unwrap()
        .with_authority(SQLITE_IFACE, Arc::new(ReadOnlySqlOnly))
        .expect("install authority");
    let mut inner = NoopCtxImpl;
    let mut cx = HostCallContext::new(&mut inner);

    // open → connect → attempt mutating execute (denied by policy)
    let out = driver
        .call_export(&ctx, &mut cx, instance, &format!("{SQLITE_IFACE}#open"), &pack(&[]))
        .await
        .unwrap();
    let db_h = match unpack(&out).into_iter().next().unwrap() {
        ComponentValue::Result(Ok(Some(b))) => match *b {
            ComponentValue::Own(ResourceHandle(h)) => h,
            _ => panic!(),
        },
        _ => panic!(),
    };
    let out = driver
        .call_export(
            &ctx,
            &mut cx,
            instance,
            &format!("{SQLITE_IFACE}#[method]database.connect"),
            &pack(&[ComponentValue::Own(ResourceHandle(db_h))]),
        )
        .await
        .unwrap();
    let conn_h = match unpack(&out).into_iter().next().unwrap() {
        ComponentValue::Result(Ok(Some(b))) => match *b {
            ComponentValue::Own(ResourceHandle(h)) => h,
            _ => panic!(),
        },
        _ => panic!(),
    };

    let err = driver
        .call_export(
            &ctx,
            &mut cx,
            instance,
            &format!("{SQLITE_IFACE}#[method]connection.execute"),
            &pack(&[
                ComponentValue::Own(ResourceHandle(conn_h)),
                ComponentValue::Str("CREATE TABLE t (n INTEGER)".into()),
                ComponentValue::List(vec![]),
            ]),
        )
        .await
        .expect_err("mutating sql must be denied by ReadOnlySqlOnly");
    assert!(
        matches!(err, DriverError::Unauthorized(_)),
        "expected Unauthorized (not Provider), got {err:?}"
    );
    eprintln!("Gate 5 (deny): {err:?}");

    // No mutation on the shared backend.
    let qr = backend
        .query(
            "SELECT name FROM sqlite_master WHERE type='table' AND name='t'",
            &[],
        )
        .unwrap();
    assert_eq!(
        qr.row_count(),
        0,
        "ReadOnlySqlOnly denied CREATE TABLE but the table still exists"
    );
    eprintln!("Gate 5 (no mutation): sqlite_master has no `t`");
}

// --- Gate 6: Disposed instance rejects calls -------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gate_6_disposed_instance_rejects() {
    let driver = NativeDriver::new();
    let component = driver.parse_component_host_backed(SQLITE_IFACE).unwrap();
    let provider = driver.register_host_provider(SQLITE_IFACE, 1).unwrap();
    let instance = driver
        .instantiate_with_imports(
            component,
            &[ImportBinding {
                interface_name: SQLITE_IFACE.into(),
                provider_handle: provider,
            }],
        )
        .unwrap();

    let registry = ServiceRegistry::new()
        .register(SqliteService::open(&SqliteConfig::in_memory()).unwrap());
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .unwrap();
    let mut inner = NoopCtxImpl;
    let mut cx = HostCallContext::new(&mut inner);

    driver.dispose_instance(instance).unwrap();
    let err = driver
        .call_export(&ctx, &mut cx, instance, &format!("{SQLITE_IFACE}#open"), &pack(&[]))
        .await
        .expect_err("disposed instance must reject calls");
    assert!(
        matches!(err, DriverError::InstanceDisposed(_)),
        "expected InstanceDisposed, got {err:?}"
    );
    eprintln!("Gate 6: disposed instance rejected: {err:?}");
}

// --- Resource-table invariants: monotonic + no-reuse-after-drop ------
//
// Explicit coverage of the user-flagged correctness properties
// beyond "stale handle fails" (gate 3):
//   * guest-visible u32 handles are allocated monotonically within
//     an instance,
//   * dropping a handle does NOT free its u32 for reuse by a
//     subsequent allocation (same-instance),
//   * independent instances have independent counters — their u32
//     spaces may OVERLAP, which is fine because the driver resolves
//     by (instance, u32), never by u32 alone (gate 4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_table_monotonic_and_no_reuse() {
    let driver = NativeDriver::new();
    let component = driver.parse_component_host_backed(SQLITE_IFACE).unwrap();
    let provider = driver.register_host_provider(SQLITE_IFACE, 1).unwrap();
    let instance = driver
        .instantiate_with_imports(
            component,
            &[ImportBinding {
                interface_name: SQLITE_IFACE.into(),
                provider_handle: provider,
            }],
        )
        .unwrap();

    let registry = ServiceRegistry::new()
        .register(SqliteService::open(&SqliteConfig::in_memory()).unwrap());
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .unwrap();
    let mut inner = NoopCtxImpl;
    let mut cx = HostCallContext::new(&mut inner);

    // Open database #1 — gets some u32, call it h1.
    let out = driver
        .call_export(&ctx, &mut cx, instance, &format!("{SQLITE_IFACE}#open"), &pack(&[]))
        .await
        .unwrap();
    let h1 = match unpack(&out).into_iter().next().unwrap() {
        ComponentValue::Result(Ok(Some(b))) => match *b {
            ComponentValue::Own(ResourceHandle(h)) => h,
            _ => panic!(),
        },
        _ => panic!(),
    };

    // Drop h1.
    driver
        .call_export(
            &ctx,
            &mut cx,
            instance,
            &format!("{SQLITE_IFACE}#[resource-drop]database"),
            &pack(&[ComponentValue::Own(ResourceHandle(h1))]),
        )
        .await
        .unwrap();

    // Open database #2 — must get a DIFFERENT u32 (counter is
    // monotonic; dropped u32 is NOT reused).
    let out = driver
        .call_export(&ctx, &mut cx, instance, &format!("{SQLITE_IFACE}#open"), &pack(&[]))
        .await
        .unwrap();
    let h2 = match unpack(&out).into_iter().next().unwrap() {
        ComponentValue::Result(Ok(Some(b))) => match *b {
            ComponentValue::Own(ResourceHandle(h)) => h,
            _ => panic!(),
        },
        _ => panic!(),
    };
    assert_ne!(h1, h2, "monotonic: dropped handle u32 was reused");
    assert!(h2 > h1, "monotonic: next allocation must strictly increase");

    // Stale h1 must still be rejected even after h2 is live.
    let err = driver
        .call_export(
            &ctx,
            &mut cx,
            instance,
            &format!("{SQLITE_IFACE}#[method]database.connect"),
            &pack(&[ComponentValue::Own(ResourceHandle(h1))]),
        )
        .await
        .expect_err("stale h1 must remain stale even after h2 is live");
    assert!(matches!(err, DriverError::UnknownResource { .. }));

    eprintln!(
        "Resource-table invariants OK: h1={h1} dropped, h2={h2} (strictly greater), stale h1 rejected"
    );
}
