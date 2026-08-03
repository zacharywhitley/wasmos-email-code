//! [`ComponentManager`] — the crate's public handle and the
//! [`ProcedureProvider`] impl entry point.
//!
//! Owns:
//!
//! - A `wasmtime::Engine` (Slice B). One engine per manager rather
//!   than one shared with `wasmos-runtime` — the CM crate is
//!   cycle-free with the runtime by design (see `lib.rs` §
//!   Installation pattern) and grabbing an engine off `HostState`
//!   would need to close that cycle. The single-engine assumption
//!   is called out in [`ComponentManager::engine`]'s doc; Slice C+
//!   flipping to a shared engine is an internal change with no
//!   public surface impact.
//! - The in-memory [`Registry`] under a single [`Mutex`] (so
//!   `&self`-only `ProcedureProvider::invoke` can mutate).
//! - The idempotency ring buffer keyed on
//!   [`InvocationContext::operation_id`] (see
//!   [`crate::procedures::IdempotencyCache`]).
//! - A [`Config`] snapshot for future tuning knobs (empty in Slice B).
//!
//! The `procedures()` list is compiled once at construction time and
//! cloned per call — the seven definitions are small and never
//! change post-construction, so the alternative (build-per-call) is
//! pure allocation cost with no upside.

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditSink, NullAuditSink};
use wasmos_metrics::{DenialCounter, NullDenialCounter};
use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition,
    ProcedureError, ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::Value;
use wasmtime::Engine;

use crate::procedures::{dispatch, IdempotencyCache};
use crate::registry::Registry;

/// Slice-B configuration. Deliberately empty so future knobs
/// (default lane preference, size caps, principal source) land as
/// additive field additions without a signature bump on
/// [`ComponentManager::new`].
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Reserved. Placeholder so `Default` + struct-update syntax
    /// stays valid when future slices grow real fields.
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
///
/// The manager owns a private `wasmtime::Engine` (Slice B) so the
/// `load` procedure can call
/// `wasmtime::component::Component::from_binary` without a
/// wasmos-runtime → component-manager dep arrow. Slice C+ may
/// promote this to a shared engine passed at construction; the
/// public surface (`ComponentManager::new`, `Default`) stays
/// stable across that flip.
pub struct ComponentManager {
    #[allow(dead_code)] // Slice C onward reads config fields.
    config: Config,
    /// Slice-B engine used by `load` for `Component::from_binary`.
    /// Constructed with only `wasm_component_model(true)` — the
    /// linker features the `HostComponentLinker` needs land with
    /// Slice C's instantiate wiring, not here.
    engine: Engine,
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
    /// ADR-0016 evidentiary audit sink. Emits
    /// `wasmos.components.component.{load,remove}` events at the
    /// ADR-0010 lifecycle boundaries in [`crate::procedures`].
    /// Defaults to [`NullAuditSink`] on the [`ComponentManager::new`]
    /// / [`Default`] constructors (with a construction-time WARN);
    /// runtime bootstrap wires a real backend via
    /// [`ComponentManager::new_with_audit`]. Fail-closed per
    /// ADR-0016 §Load-bearing invariants — a real backend that
    /// cannot commit MUST panic and this crate does NOT catch that
    /// panic; see the emission-site notes in [`crate::procedures`].
    pub(crate) audit: Arc<dyn AuditSink>,
    /// ADR-0016 companion — aggregate denial counter bumped in the
    /// `ProcedureError::Unauthorized` arm of each handler
    /// (`load`/`unload`/`instantiate`/`stop`). Unreachable today per
    /// ADR-0010 §Central capability enforcement (the central check is
    /// present-but-permissive); wired now so the counter activates
    /// automatically the moment the enforcement flip lands, matching
    /// the audit-emission branch that already routes
    /// `Unauthorized` to `Outcome::Denied`. Fail-open per the metrics
    /// contract. Defaults to [`NullDenialCounter`]; runtime bootstrap
    /// wires the shared counter via [`ComponentManager::with_metrics`].
    pub(crate) metrics: Arc<dyn DenialCounter>,
    /// Runtime-owned tenant string stamped onto every metric bump.
    /// Empty string on the default-constructor path; production
    /// wiring supplies the real value.
    pub(crate) tenant: String,
}

impl std::fmt::Debug for ComponentManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentManager")
            .field("config", &self.config)
            .field("engine", &"<wasmtime::Engine>")
            .field("state", &self.state)
            .field("definitions_len", &self.definitions.len())
            .field("audit", &"<dyn AuditSink>")
            .field("metrics", &"<dyn DenialCounter>")
            .field("tenant", &self.tenant)
            .finish()
    }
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
    ///
    /// # Errors
    ///
    /// Propagates any error from building the internal
    /// `wasmtime::Engine`. In practice `Engine::new` with just
    /// `wasm_component_model(true)` set does not fail on supported
    /// hosts; this returns `Result` so future slices can add
    /// engine-level knobs (e.g. tuning `Config::async_support`)
    /// without a signature bump.
    pub fn new(config: Config) -> Result<Self, EngineInitError> {
        Self::new_with_audit(config, default_null_audit_sink())
    }

    /// Same as [`Self::new`] but takes an explicit
    /// [`wasmos_audit::AuditSink`] — bootstrap wiring passes the
    /// runtime-installed sink through here so `load` / `unload`
    /// mutations emit against the real backend (secure-log) instead
    /// of the [`NullAuditSink`] default.
    ///
    /// Prefer this over [`Self::new`] in any callsite that has an
    /// audit sink handy (i.e. the runtime bootstrap once ADR-0016
    /// wiring lands via `audit_boot`). Tests that want to observe
    /// emitted events pass a mock sink here.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new`] — propagates any error from
    /// building the internal `wasmtime::Engine`.
    pub fn new_with_audit(
        config: Config,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, EngineInitError> {
        let mut wt = wasmtime::Config::new();
        wt.wasm_component_model(true);
        let engine =
            Engine::new(&wt).map_err(|e| EngineInitError(format!("{e:#}")))?;
        Ok(Self {
            config,
            engine,
            state: Mutex::new(State::default()),
            definitions: build_definitions(),
            audit,
            metrics: Arc::new(NullDenialCounter::new()),
            tenant: String::new(),
        })
    }

    /// Wire an aggregate denial counter + the runtime-owned tenant
    /// string into this manager. Bumps `wasmos.components.<op>.denied`
    /// (currently unreachable per ADR-0010 §Central capability
    /// enforcement, but wired so the metric activates automatically
    /// when the enforcement flip lands). Consumes + returns `Self` so
    /// bootstrap can chain the setter into the `Arc::new` step (same
    /// shape [`wasmos_capability_authority::CapabilityAuthority::with_metrics`]
    /// uses).
    #[must_use]
    pub fn with_metrics(
        mut self,
        metrics: Arc<dyn DenialCounter>,
        tenant: impl Into<String>,
    ) -> Self {
        self.metrics = metrics;
        self.tenant = tenant.into();
        self
    }

    /// Handle to the aggregate denial counter — exposed so
    /// [`crate::procedures`] can bump at the `Unauthorized` branch of
    /// each handler against the same counter the manager was
    /// constructed with.
    pub(crate) fn metrics(&self) -> &Arc<dyn DenialCounter> {
        &self.metrics
    }

    /// Handle to the manager's runtime-owned tenant string — read by
    /// [`crate::procedures`] when populating the `DenialKey.tenant`
    /// field on a bump.
    pub(crate) fn tenant(&self) -> &str {
        &self.tenant
    }

    /// Borrow the manager's private engine. Used by
    /// [`crate::procedures`]`::handle_load` to hand into
    /// [`crate::loader::load`].
    ///
    /// Slice-B design: exactly one engine per manager. Slice C
    /// may switch to sharing an engine passed in at construction —
    /// that lift is internal (this accessor keeps returning
    /// `&Engine`) so no downstream needs to know which lane owns
    /// the engine.
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Handle to the audit sink — exposed so [`crate::procedures`]
    /// can emit at `load` / `unload` boundaries against the same
    /// sink this handle was constructed with. Fail-closed per
    /// ADR-0016: consumers MUST NOT wrap `record` in `catch_unwind`
    /// or a swallowing log; a failed audit is a failed invocation.
    pub(crate) fn audit(&self) -> &Arc<dyn AuditSink> {
        &self.audit
    }
}

/// Construct a [`NullAuditSink`]-backed handle for the default
/// constructor path, emitting a WARN so operators see the drift.
///
/// [`NullAuditSink`] itself also emits a WARN on its first
/// [`AuditSink::record`] call — the two are complementary. This warn
/// fires at construction so an operator sees the default even on a
/// manager that never loads a component; the record-time warn on
/// `NullAuditSink` fires when something is actually being dropped on
/// the floor. Mirrors the shape `wasmos-capability-authority`'s
/// `default_null_audit_sink` ships.
fn default_null_audit_sink() -> Arc<dyn AuditSink> {
    log::warn!(
        target: "wasmos::component_manager",
        "no AuditSink configured — defaulting to NullAuditSink. \
         load/unload lifecycle mutations will not be recorded. \
         Wire a real backend via ComponentManager::new_with_audit \
         (see ADR-0016)."
    );
    Arc::new(NullAuditSink::new())
}

/// Wraps a `wasmtime::Engine::new` failure. Split out from
/// [`crate::loader::LoaderError`] because engine construction happens
/// once at manager build time, not per `load` call.
#[derive(Debug, thiserror::Error)]
#[error("component manager: engine construction failed: {0}")]
pub struct EngineInitError(String);

impl Default for ComponentManager {
    fn default() -> Self {
        // `Engine::new(wasm_component_model(true))` never fails on
        // supported hosts; `expect` here so `Default` stays cheap
        // for tests. Production callers should prefer `::new(...)`
        // to surface the error explicitly.
        Self::new(Config::default()).expect("engine construction infallible in practice")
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

    /// S7 audit Recommendation 3 — extends the intrinsics-only
    /// grammar test in `wasmos-runtime` (commit ddd408c) so drift on
    /// a component-manager-owned `required_capability` string is
    /// caught at authorship in this crate's own test suite, before
    /// it ever reaches the SqlService central `CapabilityId::new`
    /// sink.
    ///
    /// Asserts two independent invariants on every
    /// [`ProcedureDefinition`] this manager publishes:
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
    /// pins each cap by exact string; this one pins the *shape* so
    /// a future per-action cap added without touching that test
    /// still gets grammar-checked.
    #[test]
    fn every_required_capability_matches_adr_0012_grammar() {
        use regex::Regex;
        use wasmos_capability::CapabilityId;

        let cm = ComponentManager::default();
        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        for def in cm.procedures() {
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

    #[test]
    fn engine_is_component_model_enabled() {
        // Sanity: the manager's engine must accept a
        // minimum-viable component. Confirms `wasm_component_model(true)`
        // reached `Engine::new`.
        let cm = ComponentManager::default();
        let bytes = wat::parse_str("(component)").expect("wat");
        wasmtime::component::Component::from_binary(cm.engine(), &bytes)
            .expect("engine must parse empty component");
    }
}
