//! [`ComponentManager`] — the crate's public handle and the
//! [`ProcedureProvider`] impl entry point.
//!
//! Owns:
//!
//! - The in-memory [`Registry`] under a single [`Mutex`] (so
//!   `&self`-only `ProcedureProvider::invoke` can mutate).
//! - The idempotency ring buffer keyed on
//!   [`InvocationContext::operation_id`] (see
//!   [`crate::procedures::IdempotencyCache`]).
//! - A [`Config`] snapshot for future tuning knobs (empty in Slice A).
//!
//! The `procedures()` list is compiled once at construction time and
//! cloned per call — the seven definitions are small and never
//! change post-construction, so the alternative (build-per-call) is
//! pure allocation cost with no upside.

use std::sync::Mutex;

use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition,
    ProcedureError, ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::Value;

use crate::procedures::{dispatch, IdempotencyCache};
use crate::registry::Registry;

/// Slice-A configuration. Deliberately empty so future knobs
/// (default lane preference, size caps, principal source) land as
/// additive field additions without a signature bump on
/// [`ComponentManager::new`].
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Reserved. Placeholder so `Default` + struct-update syntax
    /// stays valid when Slice B grows real fields.
    #[doc(hidden)]
    pub _reserved: (),
}

/// The component manager. Wrap in `Arc` before handing to
/// `SqlService::register_procedure_provider`.
///
/// All mutating state (registry + idempotency cache) is behind a
/// [`Mutex`] rather than an `RwLock`: the `invoke` path always
/// mutates (write to the registry, write to the cache), so an
/// `RwLock` would never grant a read lock in isolation. `Mutex` is
/// simpler and matches the `ProcedureProvider` `&self` contract.
#[derive(Debug)]
pub struct ComponentManager {
    #[allow(dead_code)] // Slice B onward reads config fields.
    config: Config,
    /// Registry + idempotency cache under one lock. The pair is
    /// updated atomically per `invoke` — the cache stores the
    /// result of the same call that mutated the registry.
    pub(crate) state: Mutex<State>,
    /// Precomputed procedure definitions. Handed to
    /// `SqlService::register_procedure_provider` via
    /// [`ProcedureProvider::procedures`]; the same list also
    /// documents the surface for future `wasmos.sql.procedures`
    /// projection consumers.
    definitions: Vec<ProcedureDefinition>,
}

/// Combined mutable state — registry + idempotency cache.
#[derive(Debug, Default)]
pub struct State {
    /// The in-memory component + instance registry.
    pub registry: Registry,
    /// Last-N `operation-id` → result memoisation buffer for the
    /// `idempotent`-class procedures (`load`, `instantiate`).
    pub idempotency: IdempotencyCache,
}

impl ComponentManager {
    /// Construct a component manager with the given config.
    /// Infallible in Slice A — no I/O, no engine construction.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            state: Mutex::new(State::default()),
            definitions: build_definitions(),
        }
    }
}

impl Default for ComponentManager {
    fn default() -> Self {
        Self::new(Config::default())
    }
}

impl ProcedureProvider for ComponentManager {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        self.definitions.clone()
    }

    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        dispatch(self, procedure, arguments, context)
    }
}

// ---------------------------------------------------------------------
// Procedure definitions — the ADR-0010 catalog with ADR-0012 caps.
// ---------------------------------------------------------------------

/// Schema every procedure this provider publishes lives under.
/// Kept as a constant so tests and future audits can reference the
/// canonical string without a typo risk.
pub const SCHEMA: &str = "wasmos.components";

/// The seven procedure definitions per ADR-0010 §The procedure
/// catalog, with `required_capability` strings migrated to the
/// ADR-0012 grammar (`<ns>:<subsystem>/<action>`).
fn build_definitions() -> Vec<ProcedureDefinition> {
    vec![
        // list()
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "list".into(),
            parameters: Vec::new(),
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: "wasmos:component-manager/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // load(name, source, provenance)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "load".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "name".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "source".into(),
                    parameter_type: "bytes-or-path".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "provenance".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: "wasmos:component-manager/load".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // unload(component_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "unload".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "component_id".into(),
                parameter_type: "component-id".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: "wasmos:component-manager/unload".into(),
            execution_class: ExecutionClass::Atomic,
        },
        // instantiate(component_id, config)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "instantiate".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "component_id".into(),
                    parameter_type: "component-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "config".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: "wasmos:component-manager/instantiate".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // instances(component_id?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "instances".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "component_id".into(),
                parameter_type: "component-id".into(),
                required: false,
            }],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: "wasmos:component-manager/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // stop(instance_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "stop".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "instance_id".into(),
                parameter_type: "instance-id".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: "wasmos:component-manager/stop".into(),
            execution_class: ExecutionClass::Atomic,
        },
        // start(name, source, config)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "start".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "name".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "source".into(),
                    parameter_type: "bytes-or-path".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "config".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "workflow-id".into(),
            }),
            required_capability: "wasmos:component-manager/start".into(),
            execution_class: ExecutionClass::Workflow,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_seven_procedures_under_wasmos_components() {
        let cm = ComponentManager::default();
        let defs = cm.procedures();
        assert_eq!(defs.len(), 7);
        for d in &defs {
            assert_eq!(d.schema_name, SCHEMA);
        }
        let names: Vec<&str> = defs.iter().map(|d| d.procedure_name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "list",
                "load",
                "unload",
                "instantiate",
                "instances",
                "stop",
                "start",
            ]
        );
    }

    #[test]
    fn required_capabilities_use_adr_0012_grammar() {
        let cm = ComponentManager::default();
        let by_name: std::collections::HashMap<String, String> = cm
            .procedures()
            .into_iter()
            .map(|d| (d.procedure_name, d.required_capability))
            .collect();
        assert_eq!(by_name["list"], "wasmos:component-manager/read");
        assert_eq!(by_name["instances"], "wasmos:component-manager/read");
        assert_eq!(by_name["load"], "wasmos:component-manager/load");
        assert_eq!(by_name["unload"], "wasmos:component-manager/unload");
        assert_eq!(
            by_name["instantiate"],
            "wasmos:component-manager/instantiate"
        );
        assert_eq!(by_name["stop"], "wasmos:component-manager/stop");
        assert_eq!(by_name["start"], "wasmos:component-manager/start");
    }

    #[test]
    fn execution_classes_match_adr_0010() {
        let cm = ComponentManager::default();
        let by_name: std::collections::HashMap<String, ExecutionClass> = cm
            .procedures()
            .into_iter()
            .map(|d| (d.procedure_name, d.execution_class))
            .collect();
        assert_eq!(by_name["list"], ExecutionClass::Idempotent);
        assert_eq!(by_name["load"], ExecutionClass::Idempotent);
        assert_eq!(by_name["unload"], ExecutionClass::Atomic);
        assert_eq!(by_name["instantiate"], ExecutionClass::Idempotent);
        assert_eq!(by_name["instances"], ExecutionClass::Idempotent);
        assert_eq!(by_name["stop"], ExecutionClass::Atomic);
        assert_eq!(by_name["start"], ExecutionClass::Workflow);
    }
}
