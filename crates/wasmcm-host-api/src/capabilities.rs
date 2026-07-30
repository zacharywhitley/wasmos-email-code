//! Engine capability record.
//!
//! Mirrors the WIT `engine-capabilities` record. Adapters return this
//! from `HostEngine::engine_capabilities`; the guest CM runtime uses
//! it to reject components whose required core-Wasm proposals are not
//! provided by the underlying engine (surfaces as
//! [`crate::error::Error::UnsupportedFeature`] rather than a runtime
//! trap).

/// Which core-Wasm proposals the underlying engine implements.
///
/// The `Default` impl reports **no** features enabled. Adapters MUST
/// opt in to each capability explicitly rather than inherit a
/// convenient default, so a new field added in a future revision
/// causes a visible compile-time gap in each adapter (or a
/// deliberately-conservative "false" if a field is added via `..`).
// One `bool` per core-Wasm proposal is what the WIT record shape
// requires; enums or bitsets would obscure the WIT mapping and give
// nothing back — every field is orthogonal.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EngineCapabilities {
    /// Multi-value returns / block signatures.
    pub multi_value: bool,
    /// `funcref` / `externref` reference types.
    pub reference_types: bool,
    /// Bulk memory instructions and passive segments.
    pub bulk_memory: bool,
    /// More than one linear memory per module.
    pub multi_memory: bool,
    /// 64-bit-addressed linear memory.
    pub memory64: bool,
    /// Typed function references.
    pub function_references: bool,
    /// Garbage-collection value types.
    pub gc: bool,
    /// Exception-handling proposal.
    pub exceptions: bool,
    /// Threads and atomics.
    pub threads: bool,
    /// Fixed-width SIMD.
    pub simd: bool,
    /// Tail-call proposal.
    pub tail_call: bool,
    /// The engine supports re-entering [`crate::HostEngine::call`] from
    /// inside a `HostFuncCallback{,Ext,Async}` body — either because it
    /// lacks a store-re-entry ceiling (mock, WAMR, wasm-self) *and*
    /// exposes a per-invocation caller-mediated surface, or because it
    /// exposes such a surface explicitly (wasmtime-core's
    /// `WasmtimeCallerEngine`).
    ///
    /// The portable [`wasmcm-runtime`] consults this bit when synthesising
    /// an async-callback trampoline (`mint_host_callback_handle_async` /
    /// ADR-015 INV-3): backends that cannot absorb the sync re-entry the
    /// spec's `opts.callback` shape induces MUST advertise `false` here so
    /// the trampoline refuses to bind rather than silently misbehaving at
    /// call time. See
    /// [`docs/decisions/ADR-015-reentrancy-invariants.md`](../../../docs/decisions/ADR-015-reentrancy-invariants.md)
    /// §D-3.
    ///
    /// Default in [`EngineCapabilities::none`] is `false` — the
    /// conservative answer for an adapter that has not made an explicit
    /// claim.
    pub caller_mediated_call: bool,
    /// `true` when the backend can implement
    /// [`crate::HostEngine::table_grow`] and
    /// [`crate::HostEngine::table_set`] from native embedder code
    /// without cooperation from the guest module (i.e. its C API has a
    /// direct `Table::grow` / `Table::set` primitive).
    ///
    /// `false` when the backend has no such native path and must fall
    /// back to guest-side proxy funcs per
    /// [ADR-016](../../../docs/decisions/ADR-016-wamr-guest-proxy-convention.md).
    /// The specific pathology motivating the field is WAMR — its
    /// maintainers have publicly declined to expose host-side
    /// table-mutation primitives ("we prefer another approach to
    /// implement memory.grow: … export a function that uses
    /// `__builtin_wasm_memory_grow` and invoke that from the host,
    /// this should be safer than directly expose the wasm-c-api");
    /// see `docs/wamr-table-mutation-upstream-gap.md`.
    ///
    /// A `false` here is a global-per-backend claim.  Whether a
    /// specific instance can still satisfy `table_grow` / `table_set`
    /// (via ADR-016 proxy exports it declared) is a per-instance
    /// question: try the call and observe.  Callers that want to
    /// pre-check without a call can look for the
    /// `__wasmcm_proxy__table_grow__<export_name>` /
    /// `__wasmcm_proxy__table_set_funcref__<export_name>` exports on
    /// the instance.
    ///
    /// Default in [`EngineCapabilities::none`] is `false` — the
    /// conservative answer.
    pub host_side_table_mutation: bool,
}

impl EngineCapabilities {
    /// Explicit "everything false" constructor. Prefer this over
    /// `Default::default()` at adapter call sites so the intent is
    /// visible in `git grep`.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            multi_value: false,
            reference_types: false,
            bulk_memory: false,
            multi_memory: false,
            memory64: false,
            function_references: false,
            gc: false,
            exceptions: false,
            threads: false,
            simd: false,
            tail_call: false,
            caller_mediated_call: false,
            host_side_table_mutation: false,
        }
    }
}

impl Default for EngineCapabilities {
    fn default() -> Self {
        Self::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adapters that forget to set fields must inherit `false` — the
    /// runtime treats missing capability as "engine cannot do this".
    #[test]
    fn default_is_none() {
        let caps = EngineCapabilities::default();
        assert!(!caps.multi_value);
        assert!(!caps.reference_types);
        assert!(!caps.bulk_memory);
        assert!(!caps.multi_memory);
        assert!(!caps.memory64);
        assert!(!caps.function_references);
        assert!(!caps.gc);
        assert!(!caps.exceptions);
        assert!(!caps.threads);
        assert!(!caps.simd);
        assert!(!caps.tail_call);
        assert!(!caps.caller_mediated_call);
        assert!(!caps.host_side_table_mutation);
        assert_eq!(caps, EngineCapabilities::none());
    }
}
