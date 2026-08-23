//! Procedure-definition table for the authority's `ProcedureProvider`
//! surface — ADR-0011 §The four procedures + Slice-S8 `sweep-expired`
//! + ADR-0014 §S4 `bulk-grant`.
//!
//! Extracted verbatim from `authority.rs`'s "Procedure definitions"
//! section. Kept `pub(crate)` because
//! [`crate::authority::CapabilityAuthority::open_with_clock_and_audit`]
//! is the only caller; the vector's contents feed the
//! `procedures()` accessor on the [`wasmos_sql_types::procedures::ProcedureProvider`]
//! impl.

use wasmos_sql_types::procedures::{
    ExecutionClass, ParameterDefinition, ProcedureDefinition, ReturnShape,
};

use super::{CAP_ADMIN, CAP_READ, SCHEMA};

/// Build the four §17 procedure definitions.
///
/// Capabilities follow ADR-0012 grammar (see [`CAP_ADMIN`] /
/// [`CAP_READ`]). `list` is admin-gated per ADR-0011 §The four
/// procedures — the read-cap `check` is deliberately the only
/// broader-audience entry point.
pub(crate) fn build_definitions() -> Vec<ProcedureDefinition> {
    vec![
        // grant(principal, capability, constraints_json, ttl_secs?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "grant".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "constraints".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "ttl_secs".into(),
                    parameter_type: "u32".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // revoke(grant_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "revoke".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "grant_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // list(principal?, capability?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "list".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: false,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // check(principal, capability, constraints_json)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "check".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal".into(),
                    parameter_type: "principal-ref".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "capability".into(),
                    parameter_type: "capability-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "constraints".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_READ.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // sweep-expired() — Slice-S8 TTL sweep. No parameters:
        // reads `now` from the authority's own clock so operators
        // (and a future scheduler job) cannot fabricate a
        // future-dated sweep that also revokes still-live grants.
        // Returns the number of grants soft-revoked during the pass
        // as a scalar — the shape mirrors `grant` (opaque handle-
        // shaped return) so the CALL surface stays a single row.
        // Atomic per ADR-0011 §S8: the sweep mutates authority
        // state; retries on transient failures are correct only
        // if the caller understands the semantic (which is why
        // it is not marked Idempotent).
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "sweep-expired".into(),
            parameters: Vec::new(),
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // ADR-0014 §S4 — bulk-grant(grants_json). Workflow-class
        // (returns `auth:{uuid}` immediately, work happens against
        // the substrate's per-grant step history). The authority's
        // first workflow-class CALL. Same admin cap as single-grant
        // — bulk-grant is a batching optimisation, not a distinct
        // authorization surface.
        //
        // Input: JSON array of grant records, each with the same
        // shape as `grant`'s parameter tuple:
        //   [{"principal":"...", "capability":"...",
        //     "constraints":"...", "ttl_secs": 3600}]
        //
        // Return: workflow-id string (`auth:<uuidv7>`). Callers poll
        // via `wasmos.workflow.status(id)` for aggregate outcome
        // and `wasmos.workflow.describe(id)` for per-grant success
        // / failure detail.
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "bulk-grant".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "grants".into(),
                parameter_type: "policy-json".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "workflow-id".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Workflow,
        },
    ]
}
