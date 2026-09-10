//! Direct-Rust-trait tests for `SystemProjections` — the first
//! concrete `ProjectionProvider` impl in the SQL-system-interface
//! arc. Slice 3 scaffolding, no SQL engine involved yet; the
//! trait's behavior is exercised via native method calls.
//!
//! Same shape as `wasip2_host_fs.rs` — bypass higher layers,
//! exercise the trait directly, keep tests fast + offline.

use wasmos_runtime::projections::{
    ColumnType, ProjectionError, ProjectionProvider, RelationKind, ScanRequest, SystemProjections,
    Value,
};

fn empty_scan(schema: &str, relation: &str) -> ScanRequest {
    ScanRequest {
        schema_name: schema.into(),
        relation_name: relation.into(),
        filter: None,
        limit: None,
        principal: "test".into(),
        capabilities: vec![],
    }
}

fn probe() -> SystemProjections {
    SystemProjections::new(
        "sys-test-1",
        "boot-test-1",
        "ready",
        "cfg-test-1",
        "1.0.0",
        "sha256:cfg-test-1",
        "wasmtime",
        "47.0.2",
        "native",
        // Fixed timestamps so assertions are deterministic.
        1_700_000_000_000_000_000, // 2023-11-14T22:13:20Z-ish
        Some(1_700_000_000_500_000_000),
        false,
    )
}

#[test]
fn schemas_advertise_the_slice_7_catalog() {
    let p = probe();
    let schemas = p.schemas();

    // Slice 7 catalog: 7 relations across 5 schemas.
    //   wasmos.system.info                       (snapshot)
    //   wasmos.runtime.providers                 (snapshot)
    //   wasmos.runtime.features                  (snapshot)
    //   wasmos.components.instances              (snapshot)
    //   wasmos.configuration.attempts            (snapshot)
    //   wasmos.configuration.sources             (snapshot)
    //   wasmos.system.events.boot_events         (event-log)
    let schema_names: Vec<_> = schemas.iter().map(|s| s.schema_name.as_str()).collect();
    assert_eq!(
        schema_names,
        vec![
            "wasmos.system",
            "wasmos.runtime",
            "wasmos.components",
            "wasmos.configuration",
            "wasmos.system.events",
        ]
    );

    let total_relations: usize = schemas.iter().map(|s| s.relations.len()).sum();
    assert_eq!(total_relations, 7);

    // Spot-check the system.info shape.
    let sys = schemas
        .iter()
        .find(|s| s.schema_name == "wasmos.system")
        .unwrap();
    let info = &sys.relations[0];
    assert_eq!(info.relation_name, "info");
    assert!(matches!(info.kind, RelationKind::Snapshot));
    assert!(
        info.columns
            .iter()
            .any(|c| c.column_name == "started_at"
                && matches!(c.column_type, ColumnType::TimestampNs))
    );
    assert!(info
        .columns
        .iter()
        .find(|c| c.column_name == "ready_at")
        .map(|c| c.nullable)
        .unwrap_or(false));

    // Spot-check the boot_events kind is EventLog.
    let events = schemas
        .iter()
        .find(|s| s.schema_name == "wasmos.system.events")
        .unwrap();
    assert!(matches!(events.relations[0].kind, RelationKind::EventLog));
}

#[test]
fn scan_system_info_returns_the_captured_boot_snapshot() {
    let p = probe();
    let out = p.scan(&empty_scan("wasmos.system", "info")).expect("scan");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    // Column order matches schemas() declaration; slice 3 tests
    // pin that mapping.
    assert!(matches!(&row.columns[0], Value::String(s) if s == "sys-test-1"));
    assert!(matches!(&row.columns[1], Value::String(s) if s == "boot-test-1"));
    assert!(matches!(&row.columns[2], Value::String(s) if s == "ready"));
    assert!(matches!(&row.columns[3], Value::String(s) if s == "cfg-test-1"));
    // configuration_version, configuration_digest, runtime_provider,
    // wasmcm_provider elided — same pattern.
    assert!(matches!(&row.columns[8], Value::TimestampNs(v) if *v == 1_700_000_000_000_000_000));
    assert!(matches!(&row.columns[9], Value::TimestampNs(v) if *v == 1_700_000_000_500_000_000));
    assert!(matches!(&row.columns[10], Value::Bool(false)));
}

#[test]
fn scan_runtime_providers_reports_wasmtime() {
    let p = probe();
    let out = p
        .scan(&empty_scan("wasmos.runtime", "providers"))
        .expect("scan");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    assert!(matches!(&row.columns[0], Value::String(s) if s == "wasmtime"));
    assert!(matches!(&row.columns[2], Value::String(s) if s == "47.0.2"));
    // native_component_model, supports_aot, supports_runtime_compilation
    // all true.
    assert!(matches!(&row.columns[5], Value::Bool(true)));
    assert!(matches!(&row.columns[6], Value::Bool(true)));
    assert!(matches!(&row.columns[7], Value::Bool(true)));
}

#[test]
fn scan_runtime_features_is_non_empty_and_includes_native_wasip2_host() {
    let p = probe();
    let out = p
        .scan(&empty_scan("wasmos.runtime", "features"))
        .expect("scan");
    assert!(
        !out.rows.is_empty(),
        "wasmos.runtime.features must be non-empty in slice 3"
    );
    // The wasip2-host-native impl (the whole slice-earlier arc)
    // must appear — regression guard against silent host-features
    // list drift.
    let has_wasip2_host = out.rows.iter().any(|r| {
        matches!(
            &r.columns[0],
            Value::String(s) if s == "wasip2-host-primitives-native"
        )
    });
    assert!(
        has_wasip2_host,
        "wasip2-host-primitives-native feature must be present"
    );
    // Every row is fully populated (5 columns per features schema).
    assert!(out.rows.iter().all(|r| r.columns.len() == 5));
}

#[test]
fn scan_components_instances_is_empty_until_component_manager_ships() {
    let p = probe();
    let out = p
        .scan(&empty_scan("wasmos.components", "instances"))
        .expect("scan");
    assert!(
        out.rows.is_empty(),
        "wasmos.components.instances is a placeholder in slice 3 — no live tracking yet"
    );
}

#[test]
fn scan_unknown_schema_returns_schema_not_found() {
    let p = probe();
    let err = p
        .scan(&empty_scan("nope.nada", "info"))
        .expect_err("unknown schema must error");
    assert_eq!(err, ProjectionError::SchemaNotFound);
}

#[test]
fn scan_known_schema_unknown_relation_returns_relation_not_found() {
    let p = probe();
    let err = p
        .scan(&empty_scan("wasmos.system", "nonexistent"))
        .expect_err("unknown relation must error");
    assert_eq!(err, ProjectionError::RelationNotFound);
}

#[test]
fn scan_configuration_attempts_is_empty_without_builder() {
    // Direct SystemProjections::new construction (no with_discovery_
    // attempts) leaves the relation empty. Tests that want rows
    // populate via the with_* builder.
    let p = probe();
    let out = p
        .scan(&empty_scan("wasmos.configuration", "attempts"))
        .expect("scan");
    assert!(out.rows.is_empty());
}

#[test]
fn scan_configuration_attempts_with_records() {
    use wasmos_runtime::projections::ConfigurationAttemptRecord;
    let p = SystemProjections::boot_snapshot("sys", "boot").with_discovery_attempts(vec![
        ConfigurationAttemptRecord {
            attempt_index: 0,
            candidate: "env-path".into(),
            outcome_kind: "skipped".into(),
            outcome_detail: "path does not exist".into(),
        },
        ConfigurationAttemptRecord {
            attempt_index: 1,
            candidate: "hardcoded-default".into(),
            outcome_kind: "selected".into(),
            outcome_detail: String::new(),
        },
    ]);
    let out = p
        .scan(&empty_scan("wasmos.configuration", "attempts"))
        .expect("scan");
    assert_eq!(out.rows.len(), 2);
    assert!(matches!(&out.rows[0].columns[0], Value::S32(0)));
    assert!(matches!(&out.rows[0].columns[1], Value::String(s) if s == "env-path"));
    assert!(matches!(&out.rows[0].columns[2], Value::String(s) if s == "skipped"));
    assert!(matches!(&out.rows[1].columns[2], Value::String(s) if s == "selected"));
}

#[test]
fn scan_configuration_sources_with_records() {
    use wasmos_runtime::projections::ConfigurationSourceRecord;
    let p = SystemProjections::boot_snapshot("sys", "boot").with_configuration_sources(vec![
        ConfigurationSourceRecord {
            source_id: "embedded".into(),
            source_type: "in-code".into(),
            source_reference: "src/bootstrap.rs".into(),
            source_digest: "sha256:xyz".into(),
            priority: 0,
            signer: Some("wasmos-project".into()),
        },
    ]);
    let out = p
        .scan(&empty_scan("wasmos.configuration", "sources"))
        .expect("scan");
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0].columns[0], Value::String(s) if s == "embedded"));
    assert!(matches!(&out.rows[0].columns[5], Value::String(s) if s == "wasmos-project"));

    // Empty signer round-trips as Null.
    let p2 = SystemProjections::boot_snapshot("sys", "boot").with_configuration_sources(vec![
        ConfigurationSourceRecord {
            source_id: "hardcoded".into(),
            source_type: "in-code".into(),
            source_reference: "src/bootstrap.rs".into(),
            source_digest: "sha256:xyz".into(),
            priority: 0,
            signer: None,
        },
    ]);
    let out2 = p2
        .scan(&empty_scan("wasmos.configuration", "sources"))
        .expect("scan");
    assert!(matches!(&out2.rows[0].columns[5], Value::Null));
}

#[test]
fn scan_boot_events_with_records_preserves_sequence() {
    use wasmos_runtime::projections::BootEventRecord;
    let p = SystemProjections::boot_snapshot("sys", "boot").with_boot_events(vec![
        BootEventRecord {
            sequence: 0,
            timestamp_ns: 1_700_000_000_000_000_000,
            phase: "phase-0".into(),
            severity: "info".into(),
            event_code: "boot.context.assigned".into(),
            message: "system_id=sys".into(),
        },
        BootEventRecord {
            sequence: 1,
            timestamp_ns: 1_700_000_000_500_000_000,
            phase: "phase-4".into(),
            severity: "info".into(),
            event_code: "config.discovery.selected".into(),
            message: "candidate=hardcoded-default".into(),
        },
    ]);
    let out = p
        .scan(&empty_scan("wasmos.system.events", "boot_events"))
        .expect("scan");
    assert_eq!(out.rows.len(), 2);
    // sequence + phase in insertion order.
    assert!(matches!(&out.rows[0].columns[0], Value::S32(0)));
    assert!(matches!(&out.rows[1].columns[0], Value::S32(1)));
    assert!(matches!(&out.rows[0].columns[2], Value::String(s) if s == "phase-0"));
    assert!(matches!(&out.rows[1].columns[2], Value::String(s) if s == "phase-4"));
}

#[test]
fn subscribe_defaults_to_unsupported_on_slice_3() {
    let p = probe();
    let err = p
        .subscribe(&wasmos_runtime::projections::SubscriptionRequest {
            schema_name: "wasmos.system".into(),
            relation_name: "info".into(),
            principal: "test".into(),
            capabilities: vec![],
        })
        .expect_err("subscribe not wired yet in slice 3");
    assert!(matches!(err, ProjectionError::Unsupported(_)));
}
