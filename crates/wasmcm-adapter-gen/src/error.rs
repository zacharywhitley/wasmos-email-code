//! Public error / direction types surfaced by the generator entry
//! points.
//!
//! Extracted from `lib.rs` as part of the M10 R4 file-split refactor
//! — no behavioural change, the definitions are byte-identical to the
//! prior in-line versions.

/// Which direction the generated adapter marshals.
///
/// The R1 flat-passthrough body is bit-identical between the two —
/// same flat signature, same target-then-optional-post-return
/// sequence. The direction still partitions the runtime's compile
/// cache because a lift and a lower for the same [`wasmcm_ir::FuncType`]
/// have distinct call-site roles (host→guest vs guest→host), and the
/// R2 round will grow direction-specific bodies (canon-lower has no
/// `post-return` opt, and its result path may realloc into the
/// caller's memory rather than passing through the target's memory).
///
/// Kept as a distinct type from [`wasmcm_ir::Canon`]'s `Lift` / `Lower`
/// arms so this crate does not have to depend on the IR's
/// discriminant.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub enum Direction {
    /// `canon lift`: host calls a guest export. This is the direction
    /// [`crate::generate_lift_adapter`] emits.
    Lift,
    /// `canon lower`: guest calls a host callback. This is the
    /// direction [`crate::generate_lower_adapter`] emits.
    Lower,
}

/// Failure modes surfaced by [`crate::generate_lift_adapter`].
///
/// The generator deliberately returns typed errors rather than
/// panicking on every out-of-scope input — callers exercising the
/// generated-adapter path can then fall back to the interpreter
/// without a crash.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GenError {
    /// The function type carries a value family the generator does not
    /// yet emit — e.g. `error-context`, `stream<T>`, `future<T>`,
    /// `map<K, V>`, `fixed-length-list`. Distinguished from
    /// [`Self::MemoryModeNotYetImplemented`] because these arms are
    /// deferred value families rather than "we know how, memory-mode
    /// wiring lands in R2".
    #[error("unsupported value family: {reason}")]
    UnsupportedAggregate {
        /// Short one-line reason string suitable for log output.
        reason: &'static str,
    },

    /// The function type transitively carries a value that requires
    /// the adapter itself to emit canonical-ABI `load_*` / `store_*`
    /// op sequences — the fused lift-then-lower story where a
    /// `string` / `list<T>` payload has to be copied from a source
    /// component's linear memory into a target component's memory
    /// through `realloc`. The R1 generator emits only the flat
    /// canon-lift trampoline shape (where the core target reads and
    /// writes its own memory using the ptrs it receives, and the
    /// adapter itself never touches memory); fused-mode emission lands
    /// in the R2 round. Callers seeing this error should fall back to
    /// [`wasmcm_canonical`]'s interpreter path — behaviour is
    /// identical, just slower.
    ///
    /// The R1 generator currently returns this error only for
    /// callers that opt in to fused-mode emission (a future flag on
    /// [`crate::generate_lift_adapter`]); the default canon-lift path
    /// accepts `string` and `list<T>` as flat passthrough per the module
    /// docstring.
    #[error("value requires memory-mode marshalling (not yet emitted): {reason}")]
    MemoryModeNotYetImplemented {
        /// Short one-line reason string suitable for log output.
        reason: &'static str,
    },

    /// The function type declares a feature (async, callback opts)
    /// that the generator rejects up front.
    #[error("feature not supported by the R1 generator: {reason}")]
    UnsupportedFeature {
        /// Short one-line reason string suitable for log output.
        reason: &'static str,
    },

    /// A `ValType::Ref(TypeIdx)` was encountered but the resolver
    /// returned no entry. Usually a caller wiring bug (the resolver
    /// was constructed against a different component than the
    /// `FuncType` was extracted from).
    #[error("unresolved type reference: type index {index}")]
    UnresolvedTypeRef {
        /// The wire-level type index that failed to resolve.
        index: u32,
    },

    /// `core_target_idx` and `post_return_idx` collided. Callers must
    /// pass distinct import indices for the core target and its
    /// post-return function — the two have incompatible flat
    /// signatures (`params → results` vs `results → ()`) and cannot
    /// share an import slot.
    #[error("core_target_idx ({idx}) collides with post_return_idx")]
    TargetAndPostReturnCollide {
        /// The colliding index.
        idx: u32,
    },
}
