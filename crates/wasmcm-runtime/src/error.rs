//! Runtime error taxonomy — extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//!
//! Contains [`RuntimeError`] (the crate's failure enum) + the
//! [`ReentrancyKind`] classification it references. No logic changes
//! from the pre-split shape — mechanical move only. Re-exported from
//! the crate root so `wasmcm_runtime::{RuntimeError, ReentrancyKind}`
//! keeps working for downstream callers.

use alloc::string::String;

use wasmcm_ir::{ResourceId, TypeIdx};
use wasmcm_resources::{InstanceOwner, ResourceError};

/// Failure enum for the runtime.
///
/// Wraps host-engine and canonical-ABI errors so callers can pattern-
/// match on the root cause. [`RuntimeError::Unsupported`] is used for
/// every out-of-scope construct (variant/option/result, resources,
/// nested components, cross-module core imports, ...) so a caller can
/// tell "feature deferred to a later milestone" apart from a real
/// runtime failure.
#[derive(thiserror::Error, Debug)]
pub enum RuntimeError {
    /// The underlying host engine reported an error.
    #[error("engine: {0}")]
    Engine(#[from] wasmcm_host_api::Error),

    /// The canonical-ABI layer rejected a lift or lower.
    #[error("canonical: {0}")]
    Canonical(#[from] wasmcm_canonical::CanonError),

    /// The component uses a feature outside the current milestone.
    /// The payload is a short, human-readable description of the
    /// offending construct.
    #[error("unsupported feature at this milestone: {0}")]
    Unsupported(String),

    /// The requested export name was not present in the component's
    /// export list, or was present but not a func.
    #[error("export not found: {0}")]
    MissingExport(String),

    /// The named export exists but does not resolve to a `canon lift`
    /// so `call_scalar_export` has nothing to invoke.
    #[error("no callable canon lift for export {0}")]
    NotALift(String),

    /// An export's declared type does not agree with the type its
    /// canon lift produces. Surfaced at bind time from the P1 #11
    /// cross-check.
    #[error(
        "export type mismatch: declared type index {export_declared:?} disagrees with canon \
         lift target {canon_target:?}"
    )]
    TypeMismatch {
        /// The `TypeIdx` the export ascribed to the func, if any.
        export_declared: Option<TypeIdx>,
        /// The `TypeIdx` the canon lift produced.
        canon_target: TypeIdx,
    },

    /// A post-return debt-tracking rule was violated (M5).
    ///
    /// Emitted when:
    /// - a new export call would begin while the prior call's
    ///   post-return has not yet fired ("double post-return"), or
    /// - `RuntimeInstance::consume_result_and_post_return` is called
    ///   with no pending debt on record, or
    /// - a manual-mode caller tries to discharge a debt from a
    ///   different export than the one currently pending
    ///   (LIFO-only enforcement).
    #[error("post-return debt violation: {0}")]
    PostReturnDebtViolation(String),

    /// The export declared a memory-mode return type but its canon
    /// lift does not supply a `post-return` opt (M5 conformance).
    ///
    /// Surfaces only through the opt-in post-return conformance pass —
    /// standard `instantiate` remains lenient to preserve parity with
    /// wasmtime, which likewise does not enforce this at bind time.
    #[error(
        "export '{export_name}' declares a memory-mode return type but its canon lift does \
         not supply a (post-return) opt — the guest cannot reclaim the returned buffer"
    )]
    MissingPostReturn {
        /// The name of the offending export.
        export_name: String,
    },

    /// A [`wasmcm_resources`] operation failed — a stale, forged, or
    /// borrow-locked handle. Surfaced verbatim so the caller can pattern-
    /// match on the concrete arm (M6).
    #[error("resource: {0}")]
    Resource(#[from] ResourceError),

    /// A component-level type index that was expected to resolve to a
    /// `resource` type body did not. Surfaces at bind time when a canon
    /// `resource.new` / `.drop` / `.rep` names a typeidx whose IR entry
    /// is not a [`wasmcm_ir::ResourceType::Defined`]. Also surfaces at
    /// call time if a canon lift takes an `own<T>` / `borrow<T>` whose
    /// target typeidx does not resolve to a known resource identity.
    #[error("type index {type_idx:?} does not name a component-defined resource type")]
    UnknownResourceType {
        /// The offending type index.
        type_idx: TypeIdx,
    },

    /// A resource-canon op resolved a [`TypeIdx`] to a [`ResourceId`]
    /// via the enclosing instance's map, but the shared registry has
    /// no table under that id. In practice this only fires if a
    /// caller reached the registry with an id its InstanceResources
    /// does not cover — e.g. handing a nested instance's [`ResourceId`]
    /// to the outer's registry without having wired the table through
    /// the parent-instantiation context. Distinct from
    /// [`Self::UnknownResourceType`] because the `TypeIdx` resolved
    /// cleanly — the failure is table-side, not name-side.
    #[error("resource id {id:?} has no live table in the shared resource registry")]
    UnknownResourceId {
        /// The offending resource id.
        id: ResourceId,
    },

    /// A component-level import declared by the component was not
    /// supplied by the caller's `Runtime::instantiate_with_imports`
    /// map (M7). The default `Runtime::instantiate` entry point
    /// passes an empty map, so any component with imports lands here
    /// unless the caller opts into the imports-aware entry point.
    #[error("component-level import '{name}' was not satisfied by the caller")]
    UnsatisfiedImport {
        /// The wire name of the unsatisfied import.
        name: String,
    },

    /// The caller-supplied `ImportedInstance` for a func-typed
    /// import does not export a matching func under that name. Emitted
    /// at instantiate time so the mismatch cannot leak into a call.
    #[error(
        "import '{import_name}' asks for a func export on the supplied instance, but the \
         instance exposes no export named '{export_name}'"
    )]
    ImportedExportMissing {
        /// The wire name of the import being satisfied.
        import_name: String,
        /// The export name we looked up on the supplied instance
        /// (equals `import_name` in the default lookup shape).
        export_name: String,
    },

    /// A CM Canonical-ABI reentrancy rule was violated at the portable
    /// runtime layer — the generic backstop for cases where the
    /// specific rule detected is not one of the typed variants below.
    ///
    /// Landed for ADR-015 (D-2). The `String` payload names the rule
    /// and the offending code path in prose. See
    /// [`docs/decisions/ADR-015-reentrancy-invariants.md`](../../../docs/decisions/ADR-015-reentrancy-invariants.md).
    #[error("reentrancy: {0}")]
    Reentrancy(String),

    /// A specific R1 (`MAY_ENTER`) violation raised by the runtime's
    /// per-instance MAY_ENTER guard.
    ///
    /// Landed for ADR-015 INV-1 (Gap A / Gap C). Emitted when
    /// the runtime's internal `call_export_core` path observes that
    /// `instance` is already on the logical call stack — either the same
    /// instance
    /// (Gap A: `kind = SameInstance`) or an outer instance reached
    /// through a nested delegate composition (Gap C:
    /// `kind = CrossInstanceNesting`).
    ///
    /// The `from` field pinpoints which code path detected the
    /// re-entry attempt — useful for pinning tests to a specific
    /// enforcement point without instrumenting the runtime interior.
    #[error(
        "reentry into instance #{instance_id} rejected ({kind}) at {from}",
        instance_id = instance.as_u32(),
    )]
    ReentryIntoInstance {
        /// The [`InstanceOwner`] whose MAY_ENTER guard rejected the
        /// re-entry attempt.
        instance: InstanceOwner,
        /// Which flavour of R1 violation. See [`ReentrancyKind`].
        kind: ReentrancyKind,
        /// Which internal callsite caught the violation. Static string
        /// so it can be baked into the trap message without an
        /// allocation.
        from: &'static str,
    },

    /// The runtime tried to synthesise a code path that only functions
    /// against a `HostEngine` reporting
    /// [`wasmcm_host_api::EngineCapabilities::caller_mediated_call`] as
    /// `true`, but the underlying engine reports it as `false`.
    ///
    /// Landed for ADR-015 INV-3 (Gap E). Currently raised at bind-time
    /// by the host-callback trampoline mint on `Runtime` so an
    /// async-callback trampoline whose sync re-entry the backend cannot
    /// absorb refuses to bind, rather than surviving synthesis and
    /// trapping later when `opts.callback` actually fires.
    #[error(
        "operation '{operation}' requires a caller-mediated `HostEngine::call` \
         surface but the underlying engine reports `caller_mediated_call = false`"
    )]
    CallerMediatedCallRequired {
        /// A static string naming the runtime operation that needs the
        /// capability — kept concise for the trap message.
        operation: &'static str,
    },
}

/// Which flavour of MAY_ENTER violation [`RuntimeError::ReentryIntoInstance`]
/// carries. See [`docs/decisions/ADR-015-reentrancy-invariants.md`](../../../docs/decisions/ADR-015-reentrancy-invariants.md)
/// §D-1 / audit §6 for the rule catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReentrancyKind {
    /// A `HostCallbackDispatch` closure attempted to re-enter the same
    /// `RuntimeInstance` it was fired from (audit Gap A). This is
    /// always R1-illegal, regardless of backend permissiveness.
    SameInstance,
    /// An outer instance's export delegated to a nested composition
    /// whose callback body tried to re-enter the outer instance
    /// (audit Gap C, M7-era). The re-entered instance is `.instance`;
    /// the currently-executing nested instance is *not* named — it is
    /// the innermost live frame on the runtime's call-stack set.
    CrossInstanceNesting,
    /// The self-hosted `runtime_state::with_state` singleton observed
    /// a re-entrant borrow attempt (audit Gap D). Currently surfaced
    /// as a panic on the wasm32 target (converted to `wasm_unreachable`
    /// by the codegen); this arm exists so a future host-side test
    /// harness can pattern-match on the classification without needing
    /// to intern a message string.
    SelfHosted,
}

impl core::fmt::Display for ReentrancyKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::SameInstance => "same-instance",
            Self::CrossInstanceNesting => "cross-instance-nesting",
            Self::SelfHosted => "self-hosted",
        })
    }
}
