//! wasmos-chronos-guest — ADR-0015 §Rollout S3 downstream wasm-guest.
//!
//! Satisfies the `wasmos:chronos/chronos-admin@0.1.0` WIT world (see
//! `wit/deps/wasmos-chronos/chronos-admin.wit` under the repo root)
//! by exporting `wasmos:sql-procedure/provider@1.0.0` and forwarding
//! every call to the native `wasmos-chronos` crate's
//! [`ChronosProcedureProvider`] — the same trait implementation the
//! in-process boot path registers on `SqlService`. The SQL contract
//! (`CALL wasmos.chronos.*(...)`) stays byte-identical across the
//! native → wasm swap because the provider surface is the contract.
//!
//! # Shape + wiring status
//!
//! The crate + WIT wiring are in place, the emitted cdylib is
//! compose-able against the world's four upstream imports
//! (`wasmcm:host/core-engine`, `wasmos:host/timers`,
//! `sqlink:wasm/high-level`, `wasmos:audit/audit`) plus one additive
//! wrapper import (`wasi:cli/environment@0.2.0` — used only to read
//! the store-path env var), and the exported provider trait delegates
//! fully to `ChronosProcedureProvider`.
//!
//! All three follow-ups the shape-baseline landing (`e09bf88`)
//! documented as deferred are wired here:
//!
//! - **Persistence.** [`WitSqliteStore`] replaces `InMemoryStore`.
//!   The store path is read from the `WASMOS_CHRONOS_STORE_PATH`
//!   env var via `wasi:cli/environment.get-environment()`; when
//!   unset (tests, unconfigured composes) the guest falls back to
//!   `":memory:"` — same behavior surface as the pre-swap baseline
//!   for callers who never set the var, without paying the
//!   ephemeral cost in production compositions that do.
//! - **Audit.** [`WitAuditSink`] replaces `NullAuditSink` and
//!   forwards every recorded event to the imported
//!   `wasmos:audit/audit.append`. Composing a real audit-provider
//!   underneath (via `wac plug`) routes Chronos lifecycle events
//!   (create-job / update-job / delete-job / revocation-triggered-
//!   blocking) into the secure-log substrate per ADR-0015
//!   §Consequences.
//! - **Capability enforcement.** [`WitCapabilityChecker`] wraps the
//!   imported `wasmos:host/capability-authority.check(...)` (ADR-
//!   0021). Every `Component::invoke` looks up the target
//!   procedure's `required_capability` and, when set, calls
//!   `check(cap, [])` against the ambient principal the host tracks
//!   per invocation. On `Deny` the guest short-circuits to
//!   `procedure-error::unauthorized` before any Chronos state
//!   mutates — same fail-closed posture the native dispatcher's
//!   [`CapabilityChecker`] gate enforces on the driver path, only
//!   moved to the guest's export boundary because this cdylib does
//!   not run `install_all`'s driver (see §"What this guest does
//!   NOT run" below). Constraints are empty in v0.1 — an unscoped
//!   grant covering the capability suffices; tenant-scoped grants
//!   (per ADR-0011 §Tenant-constraint convention) become effective
//!   once the guest starts extracting tenant from procedure
//!   arguments in a follow-up.
//!
//! [`CapabilityChecker`]: wasmos_chronos::dispatcher::CapabilityChecker
//!
//! [`WitSqliteStore`]: wasmos_chronos::store_sqlite_wit::WitSqliteStore
//!
//! # What this guest does NOT run
//!
//! `install_all` in `wasmos-chronos` spawns a firing driver (planner
//! + dispatcher + retention compactor) on a tokio runtime. The
//! wasm-guest form does not run those — an ambient runtime driving
//! the exported `provider` trait suffices for the shape baseline.
//! When Chronos moves to true wasm-component distribution (browser /
//! edge deployment per ADR-0015 §5), the async firing path lives
//! outside this cdylib (or migrates onto `wasmos:host/timers`-based
//! polling); this landing does not commit to either.
//!
//! # Native vs. wasm builds
//!
//! The crate is a `cdylib` whose sole output is the wasm32
//! component. On native (`cargo check --manifest-path
//! crates/wasmos-chronos-guest/Cargo.toml`) the
//! `wit_bindgen::generate!` macro would expand against WIT
//! signatures whose ABI only makes sense on wasm-guest. Gating the
//! whole implementation under `#[cfg(target_family = "wasm")]`
//! produces a native cdylib that compiles cleanly and does nothing
//! — same shape as `crates/wasmos-audit-provider/src/lib.rs` and
//! the workspace's `tests/e2e-wasm32/guest/`.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

// Wasm-only glue — wit-bindgen expansion and the guest impl.
#[cfg(target_family = "wasm")]
mod component {
    use std::collections::HashMap;
    use std::sync::{Arc, OnceLock};

    use wasmos_audit::{
        AuditEvent as NativeAuditEvent, AuditId as NativeAuditId, AuditSink,
        Field as NativeAuditField, Outcome as NativeAuditOutcome,
    };
    use wasmos_chronos::procedures::ChronosProcedureProvider;
    use wasmos_chronos::store_sqlite_wit::WitSqliteStore;
    use wasmos_sql_types::procedures::{
        ExecutionClass as NativeExecClass, InvocationContext as NativeInvocationContext,
        ProcedureError as NativeProcedureError, ProcedureProvider,
        ProcedureResult as NativeProcedureResult,
    };
    use wasmos_sql_types::value::Value as NativeValue;
    use wasmos_time::SystemClock;

    // The `chronos-guest-impl` wrapper world (see `wit/world.wit`)
    // `include`s the upstream `wasmos:chronos/chronos-admin@0.1.0`
    // world. `generate_all` pulls the four imports
    // (`wasmcm:host/core-engine`, `wasmos:host/timers`,
    // `sqlink:wasm/high-level`, `wasmos:audit/audit`) plus the one
    // export (`wasmos:sql-procedure/provider`) automatically.
    //
    // NOTE: `wasmos-chronos::store_sqlite_wit` also emits a
    // `wit_bindgen::generate!` block importing
    // `sqlink:wasm/high-level`. Both expansions produce wasm
    // `#[link(wasm_import_module = "sqlink:wasm/high-level@0.1.0")]`
    // extern declarations for the same interface; the wasm linker
    // deduplicates matching imports so the two co-exist in one
    // cdylib without a symbol collision. The Rust `Connection`
    // resource type ends up defined twice (once per generate!)
    // under different module paths — that's fine because neither
    // side hands its `Connection` to the other: `WitSqliteStore`
    // opens + owns a `Connection` from its own bindings module
    // internally, and the guest never round-trips one through the
    // exported provider surface.
    wit_bindgen::generate!({
        path: "wit",
        world: "chronos-guest-impl",
        generate_all,
    });

    // The `provider` interface re-exports (via `use`) five symbols
    // from `types` — `procedure-definition`, `procedure-result`,
    // `procedure-error`, `invocation-context`, `value`. The other
    // three types (`parameter-definition`, `return-shape`,
    // `execution-class`) are field types NOT in the `use` clause,
    // so wit-bindgen keeps them in the `types` interface module.
    // The value variant lives in `wasmos:relational-projection/types`
    // (the sql-procedure `types` `use`s it from there); we import it
    // directly for the WitValue name.
    use exports::wasmos::sql_procedure::provider::{
        Guest as ProviderGuest, InvocationContext as WitInvocationContext,
        ProcedureDefinition as WitProcedureDefinition,
        ProcedureError as WitProcedureError, ProcedureResult as WitProcedureResult,
    };
    use wasmos::sql_procedure::types::{
        ExecutionClass as WitExecClass, ParameterDefinition as WitParameterDefinition,
        ReturnShape as WitReturnShape,
    };
    use wasmos::relational_projection::types::Value as WitValue;

    // Imported audit-sink surface. `wasmos:audit/audit.append` accepts
    // the WIT `event` record and returns the sealed `audit-id` (SHA-256
    // entry-hash). `Field` + `Outcome` live in the sibling `types`
    // interface — they're not re-exported via the `audit` interface's
    // `use` clause. We alias every WIT-generated identifier to a
    // `WitAudit*` name so the native ↔ WIT conversion helpers below
    // don't shadow the native mirrors from `wasmos_audit`.
    use wasmos::audit::audit::{append as wit_audit_append, Event as WitAuditEvent};
    use wasmos::audit::types::{Field as WitAuditField, Outcome as WitAuditOutcome};

    // Imported capability-authority surface (ADR-0021). One
    // `check(capability, constraints) -> decision` call per gated
    // procedure invocation; principal is ambient (from the host's
    // `wasmos:host/invocation-context.current()` — the guest does
    // NOT supply it). See [`WitCapabilityChecker::check_dispatch`]
    // for the call site and the deny-→-unauthorized bridge.
    use wasmos::host::capability_authority::{
        check as wit_capability_check, Decision as WitCapDecision,
    };

    /// Env var the guest reads at first-invoke to pick the SQLite
    /// database `WitSqliteStore` opens. Producers set this on the
    /// component instance's environment before invoking any exported
    /// provider call. Unset → `":memory:"` (see [`DEFAULT_STORE_PATH`]),
    /// matching the pre-swap `InMemoryStore` shape for test compositions
    /// that never configure persistence.
    const STORE_PATH_ENV: &str = "WASMOS_CHRONOS_STORE_PATH";

    /// Fallback store path when [`STORE_PATH_ENV`] is unset. `:memory:`
    /// is a SQLite-native identifier `sqlink:wasm/high-level.new`
    /// interprets as "open a fresh in-memory database bound to this
    /// component instance's lifetime". The behavior surface matches
    /// the pre-swap `InMemoryStore` — data lives only for the current
    /// wasm instance and vanishes on shutdown.
    const DEFAULT_STORE_PATH: &str = ":memory:";

    /// Read the store path from the ambient environment via
    /// `wasi:cli/environment.get-environment()`. Returns the first
    /// `WASMOS_CHRONOS_STORE_PATH` entry when present; otherwise
    /// [`DEFAULT_STORE_PATH`].
    ///
    /// `get_environment` is a value-import per WASI Preview 2 §env — it
    /// returns the same vector every call, so we can call it lazily at
    /// first-invoke without worrying about racing a mutation.
    fn store_path_from_env() -> String {
        wasi::cli::environment::get_environment()
            .into_iter()
            .find_map(|(k, v)| (k == STORE_PATH_ENV).then_some(v))
            .unwrap_or_else(|| DEFAULT_STORE_PATH.to_string())
    }

    /// `AuditSink` that forwards every native `AuditEvent` through the
    /// imported `wasmos:audit/audit.append` WIT function. Held by
    /// `ChronosProcedureProvider` (via `new_with_registry_and_audit`)
    /// so every lifecycle emission (create-job / update-job /
    /// delete-job / revocation-triggered-blocking, per ADR-0015
    /// §Consequences) reaches whatever audit-provider composition
    /// the outer `wac plug` graph substitutes underneath.
    ///
    /// # Fail-closed inheritance
    ///
    /// The imported `append` function's return type is `audit-id`
    /// unconditionally per ADR-0016; the underlying wasmos-audit-
    /// provider traps the calling instance on secure-log commit
    /// failure, which surfaces to Chronos as a guest trap — the same
    /// fail-closed posture ADR-0016 §Load-bearing invariants #4
    /// mandates for every real `AuditSink`. This sink itself never
    /// panics on the guest side: any failure short-circuits through
    /// the wit-bindgen call boundary as a trap the runtime observes.
    ///
    /// Zero-sized — Send + Sync + Debug fall out for free.
    #[derive(Debug, Default)]
    struct WitAuditSink;

    impl AuditSink for WitAuditSink {
        fn record(&self, event: NativeAuditEvent) -> NativeAuditId {
            wit_audit_append(&native_audit_event_to_wit(event))
        }
    }

    /// Guest-side wrapper around
    /// `wasmos:host/capability-authority.check` (ADR-0021). Each call
    /// runs against the ambient principal the host tracks per
    /// invocation — the guest never supplies principal identity, so
    /// there is nothing here for a guest to lie about.
    ///
    /// Not currently registered with a native `install_all` (the
    /// guest does not run the Chronos driver — see the module-level
    /// docs). It is invoked directly at [`Component::invoke`]'s
    /// export boundary; kept as a distinct type so the same wrapper
    /// slots into `install_all`'s `checker` option verbatim once /
    /// if a wasm-guest-hosted driver ships.
    ///
    /// Zero-sized — Send + Sync + Debug fall out for free.
    #[derive(Debug, Default)]
    struct WitCapabilityChecker;

    impl WitCapabilityChecker {
        /// Run one check against the imported host authority.
        /// Returns `Ok(())` on `Permit` (grant-id discarded — the
        /// guest doesn't publish it) and `Err(reason)` on `Deny` with
        /// the operator-diagnostic reason string forwarded verbatim.
        ///
        /// v0.1 passes no constraints. Tenant-scoped grants (ADR-
        /// 0011 §Tenant-constraint convention) require extracting
        /// tenant from procedure arguments; deferred to a follow-up.
        fn check(&self, capability: &str) -> Result<(), String> {
            match wit_capability_check(capability, &[]) {
                WitCapDecision::Permit(_grant_id) => Ok(()),
                WitCapDecision::Deny(reason) => Err(reason),
            }
        }
    }

    /// Map of procedure name → `required_capability` populated once
    /// per wasm instance from [`provider`]`().procedures()`. Keyed
    /// by the fully-qualified `schema.name` form the SQL CALL path
    /// uses so the `Component::invoke` lookup is one hash-probe per
    /// call rather than a linear rebuild of the procedure list.
    ///
    /// A procedure whose `required_capability` is the empty string
    /// (workflow scaffold, no-auth introspection — the sql-types
    /// convention for "no gate") is absent from the map, so the
    /// caller short-circuits without invoking the host authority.
    static REQUIRED_CAPABILITIES: OnceLock<HashMap<String, String>> = OnceLock::new();

    fn required_capabilities() -> &'static HashMap<String, String> {
        REQUIRED_CAPABILITIES.get_or_init(|| {
            provider()
                .procedures()
                .into_iter()
                .filter_map(|p| {
                    if p.required_capability.is_empty() {
                        return None;
                    }
                    let key = format!("{}.{}", p.schema_name, p.procedure_name);
                    Some((key, p.required_capability))
                })
                .collect()
        })
    }

    /// One-time initialized provider. Static so every exported
    /// `provider` call resolves to the same Chronos state for the
    /// wasm instance's lifetime. `OnceLock` gives us the
    /// wasm-single-threaded equivalent of a lazy static without
    /// pulling `once_cell`.
    ///
    /// # Init failure posture
    ///
    /// `WitSqliteStore::open` returning `Err` at first-invoke traps
    /// the calling instance via `expect`. This is deliberate: an
    /// unopenable store makes every downstream procedure invocation
    /// meaningless, and a trap surfaces the misconfiguration
    /// (missing wasi:filesystem preopen, malformed
    /// `WASMOS_CHRONOS_STORE_PATH`, sqlink-backend permission error)
    /// as a first-invoke failure the runtime can log with context.
    static PROVIDER: OnceLock<Arc<ChronosProcedureProvider>> = OnceLock::new();

    fn provider() -> &'static Arc<ChronosProcedureProvider> {
        PROVIDER.get_or_init(|| {
            let path = store_path_from_env();
            let store = Arc::new(WitSqliteStore::open(&path).unwrap_or_else(|e| {
                panic!(
                    "wasmos-chronos-guest: WitSqliteStore::open({path:?}) failed: {e:?}. \
                     Check the WASMOS_CHRONOS_STORE_PATH env var + the sqlink:wasm/high-level \
                     composition's filesystem preopens.",
                )
            }));
            let clock = Arc::new(SystemClock);
            Arc::new(ChronosProcedureProvider::new_with_registry_and_audit(
                store,
                clock,
                Arc::new(wasmos_chronos::cancel::ChronosCancellationRegistry::new()),
                Arc::new(WitAuditSink),
            ))
        })
    }

    struct Component;

    impl ProviderGuest for Component {
        fn procedures() -> Vec<WitProcedureDefinition> {
            provider()
                .procedures()
                .into_iter()
                .map(|p| WitProcedureDefinition {
                    schema_name: p.schema_name,
                    procedure_name: p.procedure_name,
                    parameters: p
                        .parameters
                        .into_iter()
                        .map(|param| WitParameterDefinition {
                            parameter_name: param.parameter_name,
                            // ADR-0024 §S1 — `param.parameter_type`
                            // is now `ParameterType` (was `String`).
                            // The WIT-side `WitParameterDefinition`
                            // is still stringly-typed until §S5
                            // rebuilds the guest against
                            // `wasmos:sql-procedure@2.0.0`; bridge
                            // via `From<ParameterType> for String`.
                            parameter_type: String::from(param.parameter_type),
                            required: param.required,
                        })
                        .collect(),
                    returns: p.returns.map(|r| WitReturnShape {
                        shape_kind: r.shape_kind,
                    }),
                    required_capability: p.required_capability,
                    execution_class: match p.execution_class {
                        NativeExecClass::Atomic => WitExecClass::Atomic,
                        NativeExecClass::Idempotent => WitExecClass::Idempotent,
                        NativeExecClass::Workflow => WitExecClass::Workflow,
                        NativeExecClass::BestEffort => WitExecClass::BestEffort,
                    },
                })
                .collect()
        }

        fn invoke(
            procedure: String,
            arguments: Vec<WitValue>,
            context: WitInvocationContext,
        ) -> Result<WitProcedureResult, WitProcedureError> {
            // ADR-0021 dispatch-time enforcement: procedures that
            // publish a `required_capability` gate on one host-side
            // `check(...)` against the ambient principal before any
            // Chronos state mutates. A deny short-circuits to
            // `Unauthorized`; the operator-diagnostic reason is
            // discarded here (do NOT surface — it can leak policy
            // shape per the WIT contract) and reaches operator logs
            // only via whatever secure-log substrate the composed
            // graph wires in.
            if let Some(cap) = required_capabilities().get(&procedure) {
                if WitCapabilityChecker.check(cap).is_err() {
                    return Err(WitProcedureError::Unauthorized);
                }
            }

            // Convert WIT values → native `Value`s. Both variants
            // mirror `wasmos:relational-projection/types.value` field-
            // for-field, so the mapping is a straight `match` — no
            // information loss, no fallible arms.
            let native_args: Vec<NativeValue> =
                arguments.into_iter().map(wit_to_native_value).collect();

            // Build the native `InvocationContext`. `cancel` is a
            // fresh un-raised `CancelToken` (Default). ADR-0015
            // §Rollout S3 defers the cross-guest cancel wiring to a
            // follow-up — a wasm-component cancel plumb would need
            // its own resource or a shared registry surfaced through
            // an ambient host import.
            let native_ctx = NativeInvocationContext {
                principal: context.principal,
                capabilities: context.capabilities,
                correlation_id: context.correlation_id,
                operation_id: context.operation_id,
                cancel: Default::default(),
            };

            match provider().invoke(&procedure, &native_args, &native_ctx) {
                Ok(result) => Ok(native_to_wit_result(result)),
                Err(err) => Err(native_to_wit_error(err)),
            }
        }
    }

    export!(Component);

    // ---------------------------------------------------------------
    // Type conversion helpers — wit-generated ↔ native mirrors.
    //
    // Every arm is deliberately explicit rather than a blanket
    // `From` impl: the WIT and native enums come from separate
    // crates, and a `From` impl would sit in one of them and drag a
    // dep the other direction. Keeping the conversion in the guest
    // is the shape the mandate calls out — "thin adapter code between
    // wit-bindgen's export signature and the native provider trait".
    // ---------------------------------------------------------------

    fn wit_to_native_value(v: WitValue) -> NativeValue {
        match v {
            WitValue::VNull => NativeValue::Null,
            WitValue::VBool(b) => NativeValue::Bool(b),
            WitValue::VS32(i) => NativeValue::S32(i),
            WitValue::VS64(i) => NativeValue::S64(i),
            WitValue::VF64(f) => NativeValue::F64(f),
            WitValue::VString(s) => NativeValue::String(s),
            WitValue::VBytes(b) => NativeValue::Bytes(b),
            WitValue::VTimestampNs(ns) => NativeValue::TimestampNs(ns),
            WitValue::VJson(s) => NativeValue::Json(s),
        }
    }

    fn native_to_wit_value(v: NativeValue) -> WitValue {
        match v {
            NativeValue::Null => WitValue::VNull,
            NativeValue::Bool(b) => WitValue::VBool(b),
            NativeValue::S32(i) => WitValue::VS32(i),
            NativeValue::S64(i) => WitValue::VS64(i),
            NativeValue::F64(f) => WitValue::VF64(f),
            NativeValue::String(s) => WitValue::VString(s),
            NativeValue::Bytes(b) => WitValue::VBytes(b),
            NativeValue::TimestampNs(ns) => WitValue::VTimestampNs(ns),
            NativeValue::Json(s) => WitValue::VJson(s),
        }
    }

    fn native_to_wit_result(r: NativeProcedureResult) -> WitProcedureResult {
        match r {
            NativeProcedureResult::Void => WitProcedureResult::VoidResult,
            NativeProcedureResult::Rows(rows) => {
                WitProcedureResult::Rows(rows.into_iter().map(native_to_wit_value).collect())
            }
            NativeProcedureResult::WorkflowId(id) => WitProcedureResult::WorkflowId(id),
        }
    }

    fn native_to_wit_error(e: NativeProcedureError) -> WitProcedureError {
        match e {
            NativeProcedureError::NotFound => WitProcedureError::NotFound,
            NativeProcedureError::Unauthorized => WitProcedureError::Unauthorized,
            NativeProcedureError::InvalidArgument(s) => WitProcedureError::InvalidArgument(s),
            NativeProcedureError::Conflict(s) => WitProcedureError::Conflict(s),
            NativeProcedureError::Internal(s) => WitProcedureError::Internal(s),
        }
    }

    // ---------------------------------------------------------------
    // Native `AuditEvent` → WIT `wasmos:audit/audit.event` mirror.
    //
    // Fields map 1:1 with the WIT record — the native `AuditEvent`
    // shape in `wasmos-audit` is the Rust mirror of that WIT record
    // per ADR-0016, so the conversion is a straight field move + one
    // enum arm per outcome variant. No fallible arms.
    // ---------------------------------------------------------------

    fn native_audit_event_to_wit(e: NativeAuditEvent) -> WitAuditEvent {
        WitAuditEvent {
            kind: e.kind,
            action: e.action,
            outcome: native_audit_outcome_to_wit(e.outcome),
            subject: e.subject,
            resource: e.resource,
            fields: e.fields.into_iter().map(native_audit_field_to_wit).collect(),
        }
    }

    fn native_audit_field_to_wit(f: NativeAuditField) -> WitAuditField {
        WitAuditField {
            key: f.key,
            value: f.value,
        }
    }

    const fn native_audit_outcome_to_wit(o: NativeAuditOutcome) -> WitAuditOutcome {
        match o {
            NativeAuditOutcome::Success => WitAuditOutcome::Success,
            NativeAuditOutcome::Failure => WitAuditOutcome::Failure,
            NativeAuditOutcome::Denied => WitAuditOutcome::Denied,
        }
    }
}
