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
//! # Shape baseline
//!
//! This landing is the S3 endpoint: the crate + WIT wiring are in
//! place, the emitted cdylib is compose-able against the world's
//! four imports (`wasmcm:host/core-engine`, `wasmos:host/timers`,
//! `sqlink:wasm/high-level`, `wasmos:audit/audit`), and the exported
//! provider trait delegates fully to `ChronosProcedureProvider`.
//! Persistence is the in-memory `InMemoryStore`; audit is
//! [`NullAuditSink`]. A follow-up landing wires:
//!
//! - The persistent [`store_sqlite_wit::WitSqliteStore`] behind a
//!   config knob (opening a `sqlink:wasm/high-level` connection at
//!   guest init).
//! - The real audit-provider composition via `wac plug` so
//!   `wasmos:audit/audit.append` reaches the secure-log substrate.
//! - A `CapabilityChecker` reaching through
//!   `wasmos:capability-authority` for dispatch-time enforcement.
//!
//! [`store_sqlite_wit::WitSqliteStore`]: wasmos_chronos::store_sqlite_wit::WitSqliteStore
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
    use std::sync::{Arc, OnceLock};

    use wasmos_audit::NullAuditSink;
    use wasmos_chronos::procedures::ChronosProcedureProvider;
    use wasmos_chronos::store::InMemoryStore;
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
    // side hands its `Connection` to the other in the shape
    // baseline (the guest uses `InMemoryStore`).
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

    /// One-time initialized provider. Static so every exported
    /// `provider` call resolves to the same in-memory Chronos state
    /// for the wasm instance's lifetime. `OnceLock` gives us the
    /// wasm-single-threaded equivalent of a lazy static without
    /// pulling `once_cell`.
    static PROVIDER: OnceLock<Arc<ChronosProcedureProvider>> = OnceLock::new();

    fn provider() -> &'static Arc<ChronosProcedureProvider> {
        PROVIDER.get_or_init(|| {
            let store = Arc::new(InMemoryStore::new());
            let clock = Arc::new(SystemClock);
            Arc::new(ChronosProcedureProvider::new_with_registry_and_audit(
                store,
                clock,
                Arc::new(wasmos_chronos::cancel::ChronosCancellationRegistry::new()),
                Arc::new(NullAuditSink::new()),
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
                            parameter_type: param.parameter_type,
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
}
