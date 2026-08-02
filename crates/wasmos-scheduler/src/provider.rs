//! [`SchedulerProcedureProvider`] — the [`ProcedureProvider`] impl
//! that publishes the eight `wasmos.scheduler.*` procedures.
//!
//! Owns:
//!
//! - An [`Arc<SchedulerEngine>`] handle (the store today; Slice S2
//!   grows the driver-task handle behind it).
//! - A [`Config`] snapshot for future tuning knobs (empty in Slice S1).
//! - The precomputed [`ProcedureDefinition`] list — the eight
//!   definitions never change post-construction, so building once
//!   at `new` time and cloning per `procedures()` call avoids
//!   repeated allocation.

use std::sync::Arc;

use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition,
    ProcedureError, ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::Value;

use crate::engine::SchedulerEngine;
use crate::procedures::dispatch;

/// Slice-S1 configuration. Deliberately empty so future knobs
/// (default cron parser mode, dispatch-task shutdown drain window,
/// history-retention default) land as additive fields without a
/// signature bump on [`SchedulerProcedureProvider::new`].
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Reserved. Placeholder so `Default` + struct-update syntax
    /// stays valid when Slice S2 grows real fields.
    #[doc(hidden)]
    pub _reserved: (),
}

/// The `ProcedureProvider` impl. Wrap in `Arc` before handing to
/// `SqlService::register_procedure_provider` (see `install()` at
/// the crate root — that is the canonical construction path).
#[derive(Debug)]
pub struct SchedulerProcedureProvider {
    /// Shared handle to the engine + store. Cloned into every
    /// dispatch call so the store outlives any transient borrow.
    engine: Arc<SchedulerEngine>,
    /// Slice-S1 config snapshot. Unused today; kept so future
    /// knobs (drain window, cron mode) do not force a constructor
    /// change.
    #[allow(dead_code)] // Slice S2 onward reads config fields.
    config: Config,
    /// Precomputed procedure definitions per ADR-0013 §Decision.
    /// Handed to `SqlService::register_procedure_provider` via
    /// [`ProcedureProvider::procedures`].
    definitions: Vec<ProcedureDefinition>,
}

impl SchedulerProcedureProvider {
    /// Construct a provider around a shared engine handle. The
    /// engine already carries the store; the provider adds the
    /// procedure surface.
    #[must_use]
    pub fn new(engine: Arc<SchedulerEngine>, config: Config) -> Self {
        Self {
            engine,
            config,
            definitions: build_definitions(),
        }
    }

    /// Borrow the underlying engine handle. Test-facing.
    #[must_use]
    pub fn engine(&self) -> &Arc<SchedulerEngine> {
        &self.engine
    }
}

impl ProcedureProvider for SchedulerProcedureProvider {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        self.definitions.clone()
    }

    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        dispatch(&self.engine, procedure, arguments, context)
    }
}

// ---------------------------------------------------------------------
// Procedure definitions — the ADR-0013 catalog with ADR-0012 caps.
// ---------------------------------------------------------------------

/// Schema every procedure this provider publishes lives under.
/// Kept as a constant so tests and future audits can reference the
/// canonical string without a typo risk.
pub const SCHEMA: &str = "wasmos.scheduler";

/// Cap on every mutating CALL. Per ADR-0012's grammar decision +
/// ADR-0013 §Decision central-capability line.
pub const CAP_ADMIN: &str = "wasmos:scheduler/admin";

/// Read-only cap on `list` / `describe`. Per ADR-0012 §Consequences
/// scheduler-plan-callout — read/write are split.
pub const CAP_READ: &str = "wasmos:scheduler/read";

/// The eight procedure definitions per ADR-0013 §Procedure-surface,
/// with `required_capability` strings using the ADR-0012 grammar
/// (`<ns>:<subsystem>/<action>`).
///
/// One flat function on purpose: the definitions form a single
/// contract table that reviewers read top-to-bottom against the
/// ADR. Breaking it into eight one-shot helpers hides that
/// property behind indirection without buying any reuse.
#[allow(clippy::too_many_lines)]
fn build_definitions() -> Vec<ProcedureDefinition> {
    vec![
        // schedule(name, target, arguments, trigger, idempotency_key?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "schedule".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "name".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "target".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "arguments".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "trigger".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "idempotency_key".into(),
                    parameter_type: "string".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // cancel(job_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "cancel".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "job_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // pause(job_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "pause".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "job_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // resume(job_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "resume".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "job_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
        // trigger-now(job_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "trigger-now".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "job_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "workflow-id".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Workflow,
        },
        // list(filter?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "list".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "filter".into(),
                parameter_type: "policy-json".into(),
                required: false,
            }],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: CAP_READ.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // describe(job_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "describe".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "job_id".into(),
                parameter_type: "uuid".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: CAP_READ.into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // purge-history(job_id, older_than)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "purge-history".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "job_id".into(),
                    parameter_type: "uuid".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "older_than".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: CAP_ADMIN.into(),
            execution_class: ExecutionClass::Atomic,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::InMemoryStore;

    fn provider() -> SchedulerProcedureProvider {
        let store: Arc<dyn crate::store::SchedulerStore> = Arc::new(InMemoryStore::new());
        let engine = Arc::new(SchedulerEngine::new(store));
        SchedulerProcedureProvider::new(engine, Config::default())
    }

    /// S7 audit Recommendation 3 — extends the intrinsics-only
    /// grammar test in `wasmos-runtime` (commit ddd408c) so drift on
    /// a scheduler-owned `required_capability` string is caught at
    /// authorship in this crate's own test suite, before it ever
    /// reaches the SqlService central `CapabilityId::new` sink.
    ///
    /// Asserts two independent invariants on every
    /// [`ProcedureDefinition`] this provider publishes:
    ///
    /// 1. `wasmos_capability::CapabilityId::new(&s)` accepts the
    ///    string (the parser is intentionally loose — rejects only
    ///    empty / whitespace — so this is the weakest half).
    /// 2. The string matches the ADR-0012 grammar regex
    ///    `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`
    ///    — the strong half that would have caught H-1
    ///    (`wasmos.system.admin`) the moment it was authored.
    ///
    /// Complements the existing
    /// [`required_capabilities_use_adr_0012_grammar`] test, which
    /// pins each cap by name against the `CAP_ADMIN`/`CAP_READ`
    /// constants; this one pins the *shape* against ADR-0012 so a
    /// future cap added without touching those constants still
    /// gets grammar-checked.
    #[test]
    fn every_required_capability_matches_adr_0012_grammar() {
        use regex::Regex;
        use wasmos_capability::CapabilityId;

        let p = provider();
        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        for def in p.procedures() {
            assert!(
                CapabilityId::new(&def.required_capability).is_ok(),
                "{}.{}: required_capability {:?} failed CapabilityId::new parse",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
            assert!(
                re.is_match(&def.required_capability),
                "{}.{}: required_capability {:?} does not match ADR-0012 \
                 grammar `<namespace>:<subsystem>/<action>[@<version>]`",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
        }
    }

    #[test]
    fn declares_eight_procedures_under_wasmos_scheduler() {
        let p = provider();
        let defs = p.procedures();
        assert_eq!(defs.len(), 8);
        for d in &defs {
            assert_eq!(d.schema_name, SCHEMA);
        }
        let names: Vec<&str> = defs.iter().map(|d| d.procedure_name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "schedule",
                "cancel",
                "pause",
                "resume",
                "trigger-now",
                "list",
                "describe",
                "purge-history",
            ]
        );
    }

    #[test]
    fn required_capabilities_use_adr_0012_grammar() {
        let p = provider();
        let by_name: std::collections::HashMap<String, String> = p
            .procedures()
            .into_iter()
            .map(|d| (d.procedure_name, d.required_capability))
            .collect();
        // Admin cap on every mutating CALL.
        for admin in [
            "schedule",
            "cancel",
            "pause",
            "resume",
            "trigger-now",
            "purge-history",
        ] {
            assert_eq!(
                by_name[admin], CAP_ADMIN,
                "{admin} should be gated by admin cap"
            );
        }
        // Read cap on read-only CALLs.
        assert_eq!(by_name["list"], CAP_READ);
        assert_eq!(by_name["describe"], CAP_READ);
    }

    #[test]
    fn execution_classes_match_adr_0013() {
        let p = provider();
        let by_name: std::collections::HashMap<String, ExecutionClass> = p
            .procedures()
            .into_iter()
            .map(|d| (d.procedure_name, d.execution_class))
            .collect();
        assert_eq!(by_name["schedule"], ExecutionClass::Idempotent);
        assert_eq!(by_name["cancel"], ExecutionClass::Atomic);
        assert_eq!(by_name["pause"], ExecutionClass::Atomic);
        assert_eq!(by_name["resume"], ExecutionClass::Atomic);
        assert_eq!(by_name["trigger-now"], ExecutionClass::Workflow);
        assert_eq!(by_name["list"], ExecutionClass::Idempotent);
        assert_eq!(by_name["describe"], ExecutionClass::Idempotent);
        assert_eq!(by_name["purge-history"], ExecutionClass::Atomic);
    }
}
