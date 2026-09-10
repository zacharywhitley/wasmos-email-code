//! ADR-0011 S7 audit L-1 / Recommendation 5 — boot-log audit trail
//! for the default `@<version>` pinning ADR-0012 §Version-suffix
//! normalization warns about.
//!
//! `bootstrap::default_version_pinned_caps` walks the
//! `SqlService::procedures()` catalog and returns the sorted,
//! deduplicated set of ADR-0012 grammar-conformant `wasmos:*` caps
//! that omit `@<version>` — i.e. the caps the authority silently
//! pins to `@1.0.0` at first-boot. This test file exercises the
//! filter/sort/dedup contract directly against synthetic
//! `ProcedureDefinition` inputs so the L-1 audit trail is regression-
//! tested without spinning up a full boot.
//!
//! Log-line capture is not attempted here — wasmos-runtime does not
//! ship a log fixture and adding one for one info-line felt heavier
//! than the audit doc asked for. The bootstrap emitter's own coverage
//! is by construction: the log call is a single `log::info!` inside a
//! `if !pinned.is_empty()` guard that formats the same `Vec<String>`
//! this helper returns.

use wasmos_runtime::bootstrap::{default_version_pinned_caps, DEFAULT_CAPABILITY_VERSION};
use wasmos_sql_types::procedures::{ExecutionClass, ProcedureDefinition};

fn proc(schema: &str, name: &str, cap: &str) -> ProcedureDefinition {
    ProcedureDefinition {
        schema_name: schema.into(),
        procedure_name: name.into(),
        parameters: Vec::new(),
        returns: None,
        required_capability: cap.into(),
        execution_class: ExecutionClass::Idempotent,
    }
}

#[test]
fn default_capability_version_matches_adr_0012() {
    // ADR-0012 §Version-suffix normalization pins the first default
    // for every wasmos-owned procedure-guarding cap at `@1.0.0`.
    // Guard against drift: if this constant moves, either the ADR
    // moved too (bump it here and update the copy-paste comment on
    // the const) or someone edited the constant without the ADR
    // (revert this file).
    assert_eq!(DEFAULT_CAPABILITY_VERSION, "@1.0.0");
}

#[test]
fn boot_log_names_default_version_pinnings() {
    // Fixture provider surface: three unversioned wasmos-namespaced
    // caps (should be pinned + logged), plus one already-versioned
    // cap (excluded — no pinning happens), plus one foreign-namespace
    // cap (excluded — ADR-0012 rule 3 forbids the implicit fallback),
    // plus one non-grammar-conformant string (excluded — H-1-shaped;
    // covered by the separate grammar-parse test).
    let procs = vec![
        proc("wasmos.components", "load", "wasmos:component-manager/load"),
        proc("wasmos.components", "read", "wasmos:component-manager/read"),
        proc("wasmos.scheduler", "admin", "wasmos:scheduler/admin"),
        proc("wasmos.runtime", "http", "wasmos:runtime/http@0.3.0"),
        proc("wasmcm.host", "invoke", "wasmcm:host/invoke@0.1.0"),
        proc("wasmos.system", "refresh", "wasmos.system.admin"),
    ];

    let pinned = default_version_pinned_caps(&procs);
    assert_eq!(
        pinned,
        vec![
            "wasmos:component-manager/load",
            "wasmos:component-manager/read",
            "wasmos:scheduler/admin",
        ],
        "expected only the ADR-0012 wasmos:* caps that omit @version",
    );
}

#[test]
fn default_version_pinned_caps_dedupes_shadowing_providers() {
    // M-1 shadowing example: two providers claiming the same
    // fully-qualified cap (`wasmos-scheduler` + `wasmos-scheduler-
    // compat` both declare `wasmos:scheduler/admin`). The pin audit
    // should collapse the duplicate — one cap gets one default pin,
    // regardless of how many providers surface it.
    let procs = vec![
        proc("wasmos.scheduler", "admin", "wasmos:scheduler/admin"),
        proc("wasmos.scheduler.compat", "admin", "wasmos:scheduler/admin"),
        proc("wasmos.scheduler", "read", "wasmos:scheduler/read"),
    ];

    let pinned = default_version_pinned_caps(&procs);
    assert_eq!(
        pinned,
        vec!["wasmos:scheduler/admin", "wasmos:scheduler/read"],
        "duplicate cap across shadowing providers must collapse",
    );
}

#[test]
fn default_version_pinned_caps_is_deterministic_across_input_orders() {
    // Providers register in whatever order bootstrap wires them; the
    // audit log line must not churn across boots because a slice
    // added a provider earlier or later. Two shuffled inputs must
    // yield the same output.
    let procs_a = vec![
        proc("a", "1", "wasmos:scheduler/read"),
        proc("b", "2", "wasmos:chronos/admin"),
        proc("c", "3", "wasmos:capability-authority/admin"),
    ];
    let procs_b = vec![
        proc("c", "3", "wasmos:capability-authority/admin"),
        proc("a", "1", "wasmos:scheduler/read"),
        proc("b", "2", "wasmos:chronos/admin"),
    ];
    assert_eq!(
        default_version_pinned_caps(&procs_a),
        default_version_pinned_caps(&procs_b),
    );
    // And that shared output is alphabetically sorted — the log
    // reader's mental model.
    let expected = vec![
        "wasmos:capability-authority/admin",
        "wasmos:chronos/admin",
        "wasmos:scheduler/read",
    ];
    assert_eq!(default_version_pinned_caps(&procs_a), expected);
}

#[test]
fn default_version_pinned_caps_empty_when_all_versioned() {
    // Post-first-bump future: once every wasmos-namespaced cap
    // carries `@<version>`, the helper returns an empty vec and the
    // bootstrap emitter stays quiet (no log line). Guards against a
    // future refactor accidentally logging the empty list.
    let procs = vec![
        proc(
            "wasmos.components",
            "load",
            "wasmos:component-manager/load@1.0.0",
        ),
        proc("wasmos.scheduler", "admin", "wasmos:scheduler/admin@2.0.0"),
    ];
    assert!(default_version_pinned_caps(&procs).is_empty());
}
