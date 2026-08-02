//! Slice-11 tests for the CALL surface + intrinsic
//! `wasmos.system.refresh` + external ProcedureProvider dispatch.

use std::sync::{Arc, Mutex};

use wasmos_runtime::procedures::{
    ExecutionClass, InvocationContext, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult,
};
use wasmos_runtime::projections::{
    ProjectionProvider, SystemProjections, Value,
};
use wasmos_runtime::sql::{SqlError, SqlService};

// ---------------------------------------------------------------------
// Intrinsic wasmos.system.refresh
// ---------------------------------------------------------------------

fn probe_service() -> SqlService {
    let mut svc = SqlService::new().expect("open");
    let p: Arc<dyn ProjectionProvider> = Arc::new(SystemProjections::boot_snapshot(
        "sys-proc-test",
        "boot-proc-test",
    ));
    svc.register_provider(p);
    svc.refresh().expect("initial refresh");
    svc
}

#[test]
fn call_wasmos_system_refresh_succeeds() {
    let svc = probe_service();
    let out = svc.execute("CALL wasmos.system.refresh()").expect("CALL");
    assert!(out.rows.is_empty());
    assert!(out.column_names.is_empty());
    assert_eq!(out.rows_affected, 0);
}

#[test]
fn call_intrinsic_refresh_re_materializes_projection_data() {
    // Register a provider that returns different rows on each scan
    // (via interior mutability), refresh via CALL, verify the new
    // rows are visible.
    struct MutableProvider {
        counter: Mutex<u32>,
    }
    impl ProjectionProvider for MutableProvider {
        fn schemas(&self) -> Vec<wasmos_runtime::projections::SchemaDefinition> {
            use wasmos_runtime::projections::{
                ColumnDefinition, ColumnType, RelationDefinition, RelationKind,
                SchemaDefinition,
            };
            vec![SchemaDefinition {
                schema_name: "wasmos.test".into(),
                relations: vec![RelationDefinition {
                    relation_name: "counter".into(),
                    columns: vec![ColumnDefinition::required("value", ColumnType::S32)],
                    kind: RelationKind::Snapshot,
                }],
            }]
        }
        fn scan(
            &self,
            request: &wasmos_runtime::projections::ScanRequest,
        ) -> Result<
            wasmos_runtime::projections::RowStream,
            wasmos_runtime::projections::ProjectionError,
        > {
            use wasmos_runtime::projections::{ProjectionError, Row, RowStream};
            if request.schema_name != "wasmos.test" {
                return Err(ProjectionError::SchemaNotFound);
            }
            let v = *self.counter.lock().unwrap();
            Ok(RowStream {
                rows: vec![Row {
                    columns: vec![Value::S32(v as i32)],
                }],
            })
        }
    }

    let provider = Arc::new(MutableProvider {
        counter: Mutex::new(0),
    });
    let provider_dyn: Arc<dyn ProjectionProvider> = provider.clone();

    let mut svc = SqlService::new().expect("open");
    svc.register_provider(provider_dyn);
    svc.refresh().expect("initial refresh");

    // Round 1: read value.
    let out = svc
        .execute("SELECT value FROM \"wasmos.test.counter\"")
        .expect("SELECT round 1");
    assert!(matches!(&out.rows[0][0], Value::S64(0)));

    // Bump the counter under the provider's mutex.
    *provider.counter.lock().unwrap() = 42;

    // Round 2: no refresh — SELECT still sees the old materialized
    // value (proves materialization is real, not a live view).
    let out = svc
        .execute("SELECT value FROM \"wasmos.test.counter\"")
        .expect("SELECT round 2 pre-refresh");
    assert!(matches!(&out.rows[0][0], Value::S64(0)));

    // CALL refresh → new value visible.
    svc.execute("CALL wasmos.system.refresh()").expect("CALL refresh");
    let out = svc
        .execute("SELECT value FROM \"wasmos.test.counter\"")
        .expect("SELECT round 3 post-refresh");
    assert!(matches!(&out.rows[0][0], Value::S64(42)));
}

// ---------------------------------------------------------------------
// External ProcedureProvider dispatch
// ---------------------------------------------------------------------

struct MockProvider {
    call_count: Mutex<u32>,
}

impl ProcedureProvider for MockProvider {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        vec![
            ProcedureDefinition {
                schema_name: "mock.demo".into(),
                procedure_name: "ping".into(),
                parameters: Vec::new(),
                returns: None,
                required_capability: "mock.demo.ping".into(),
                execution_class: ExecutionClass::Atomic,
            },
            ProcedureDefinition {
                schema_name: "mock.demo".into(),
                procedure_name: "echo".into(),
                parameters: vec![wasmos_runtime::procedures::ParameterDefinition {
                    parameter_name: "message".into(),
                    parameter_type: "string".into(),
                    required: true,
                }],
                returns: None,
                required_capability: "mock.demo.echo".into(),
                execution_class: ExecutionClass::Atomic,
            },
        ]
    }

    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        *self.call_count.lock().unwrap() += 1;
        match procedure {
            "ping" => Ok(ProcedureResult::Void),
            "echo" => match arguments.first() {
                Some(Value::String(s)) => Ok(ProcedureResult::Rows(vec![Value::String(
                    format!("echo: {s}"),
                )])),
                _ => Err(ProcedureError::InvalidArgument(
                    "echo needs one string arg".into(),
                )),
            },
            _ => Err(ProcedureError::NotFound),
        }
    }
}

#[test]
fn call_external_procedure_provider_dispatches() {
    let mock = Arc::new(MockProvider {
        call_count: Mutex::new(0),
    });
    let mock_dyn: Arc<dyn ProcedureProvider> = mock.clone();

    let mut svc = SqlService::new().expect("open");
    svc.register_procedure_provider(mock_dyn);

    // Void return.
    let out = svc.execute("CALL mock.demo.ping()").expect("ping");
    assert!(out.rows.is_empty());
    assert_eq!(*mock.call_count.lock().unwrap(), 1);

    // Rows return with a string arg.
    let out = svc
        .execute("CALL mock.demo.echo('hello')")
        .expect("echo");
    assert_eq!(out.column_names, vec!["result"]);
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::String(s) if s == "echo: hello"));
    assert_eq!(*mock.call_count.lock().unwrap(), 2);
}

#[test]
fn call_unknown_procedure_returns_not_found() {
    let svc = probe_service();
    let err = svc
        .execute("CALL wasmos.nonexistent.method()")
        .expect_err("unknown procedure must error");
    assert!(matches!(err, SqlError::NotFound(_)), "got {err:?}");
}

#[test]
fn call_unknown_intrinsic_returns_not_found() {
    let svc = probe_service();
    let err = svc
        .execute("CALL wasmos.system.not_a_real_intrinsic()")
        .expect_err("unknown intrinsic must error");
    assert!(matches!(err, SqlError::NotFound(_)), "got {err:?}");
}

#[test]
fn malformed_call_returns_syntax_error() {
    let svc = probe_service();
    // Missing parens.
    let err = svc
        .execute("CALL wasmos.system.refresh")
        .expect_err("missing parens");
    assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
}

#[test]
fn call_with_quoted_fully_qualified_name_works() {
    let svc = probe_service();
    // Quoted-identifier form matches the SELECT convention.
    let out = svc
        .execute("CALL \"wasmos.system.refresh\"()")
        .expect("quoted CALL");
    assert!(out.rows.is_empty());
}

#[test]
fn procedures_enumeration_includes_intrinsic_and_external() {
    let mock: Arc<dyn ProcedureProvider> = Arc::new(MockProvider {
        call_count: Mutex::new(0),
    });
    let mut svc = SqlService::new().expect("open");
    svc.register_procedure_provider(mock);

    let procs = svc.procedures();
    // Intrinsic refresh + mock ping + mock echo = 3.
    assert_eq!(procs.len(), 3);
    let names: Vec<String> = procs
        .iter()
        .map(|p| format!("{}.{}", p.schema_name, p.procedure_name))
        .collect();
    assert!(names.iter().any(|n| n == "wasmos.system.refresh"));
    assert!(names.iter().any(|n| n == "mock.demo.ping"));
    assert!(names.iter().any(|n| n == "mock.demo.echo"));
}

// ---------------------------------------------------------------------
// Slice-S7 M-1 — boot-time (schema, procedure) collision guard
// ---------------------------------------------------------------------

/// Minimal provider that declares a single `(schema, procedure)` pair.
/// Used by the M-1 collision tests to prove
/// `try_register_procedure_provider` refuses a second provider that
/// claims the same fully-qualified name a previously-registered
/// provider owns.
struct CollisionProvider {
    schema: String,
    procedure: String,
}

impl ProcedureProvider for CollisionProvider {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        vec![ProcedureDefinition {
            schema_name: self.schema.clone(),
            procedure_name: self.procedure.clone(),
            parameters: Vec::new(),
            returns: None,
            required_capability: "wasmos:test/admin".into(),
            execution_class: ExecutionClass::Atomic,
        }]
    }

    fn invoke(
        &self,
        _procedure: &str,
        _arguments: &[Value],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        Ok(ProcedureResult::Void)
    }
}

#[test]
#[should_panic(expected = "procedure collision")]
fn register_procedure_provider_panics_on_schema_procedure_collision() {
    // Two providers claiming the same (schema, procedure) pair. The
    // infallible `register_procedure_provider` MUST refuse the
    // second registration by panicking — boot code that doesn't
    // want to abort should be using `try_register_procedure_provider`
    // instead.
    let first: Arc<dyn ProcedureProvider> = Arc::new(CollisionProvider {
        schema: "wasmos.scheduler".into(),
        procedure: "enqueue".into(),
    });
    let second: Arc<dyn ProcedureProvider> = Arc::new(CollisionProvider {
        schema: "wasmos.scheduler".into(),
        procedure: "enqueue".into(),
    });
    let mut svc = SqlService::new().expect("open");
    svc.register_procedure_provider(first);
    svc.register_procedure_provider(second); // must panic
}

#[test]
fn try_register_procedure_provider_returns_collision_error() {
    let first: Arc<dyn ProcedureProvider> = Arc::new(CollisionProvider {
        schema: "wasmos.scheduler".into(),
        procedure: "enqueue".into(),
    });
    let second: Arc<dyn ProcedureProvider> = Arc::new(CollisionProvider {
        schema: "wasmos.scheduler".into(),
        procedure: "enqueue".into(),
    });
    let mut svc = SqlService::new().expect("open");
    svc.try_register_procedure_provider(first)
        .expect("first registration must succeed (no prior claim)");
    let err = svc
        .try_register_procedure_provider(second)
        .expect_err("second registration must collide");
    match err {
        SqlError::ProcedureCollision {
            schema,
            procedure,
            existing_provider_index,
        } => {
            assert_eq!(schema, "wasmos.scheduler");
            assert_eq!(procedure, "enqueue");
            assert_eq!(existing_provider_index, 0);
        }
        other => panic!("expected ProcedureCollision, got {other:?}"),
    }

    // The failed registration MUST NOT have been appended — the
    // procedure list still shows just the intrinsic + the one
    // provider registration that succeeded.
    let procs = svc.procedures();
    let scheduler_enqueue = procs
        .iter()
        .filter(|p| p.schema_name == "wasmos.scheduler" && p.procedure_name == "enqueue")
        .count();
    assert_eq!(
        scheduler_enqueue, 1,
        "collided registration must not append a duplicate"
    );
}

#[test]
fn try_register_procedure_provider_succeeds_when_no_collision() {
    // Two providers on different schemas — no overlap, both should
    // register cleanly. Guards against the false-positive edge:
    // the collision walk MUST NOT trip on unrelated providers.
    let a: Arc<dyn ProcedureProvider> = Arc::new(CollisionProvider {
        schema: "wasmos.scheduler".into(),
        procedure: "enqueue".into(),
    });
    let b: Arc<dyn ProcedureProvider> = Arc::new(CollisionProvider {
        schema: "wasmos.chronos".into(),
        procedure: "enqueue".into(),
    });
    // Same schema but different procedure — also non-colliding.
    let c: Arc<dyn ProcedureProvider> = Arc::new(CollisionProvider {
        schema: "wasmos.scheduler".into(),
        procedure: "cancel".into(),
    });
    let mut svc = SqlService::new().expect("open");
    svc.try_register_procedure_provider(a).expect("a");
    svc.try_register_procedure_provider(b).expect("b");
    svc.try_register_procedure_provider(c).expect("c");

    let procs = svc.procedures();
    let names: Vec<String> = procs
        .iter()
        .map(|p| format!("{}.{}", p.schema_name, p.procedure_name))
        .collect();
    assert!(names.iter().any(|n| n == "wasmos.scheduler.enqueue"));
    assert!(names.iter().any(|n| n == "wasmos.chronos.enqueue"));
    assert!(names.iter().any(|n| n == "wasmos.scheduler.cancel"));
}
