//! Error and trap types surfaced across the host boundary.
//!
//! Mirrors the WIT `error` and `trap-code` variants. Adapter-specific
//! trap taxonomies never leak: an adapter that cannot classify a trap
//! emits [`TrapCode::Other`] and preserves the underlying message
//! (see ADR-002).

use alloc::string::String;

/// The 12-arm canonical trap enum matching the WIT `trap-code` variant.
///
/// Each arm corresponds to a named trap condition from the core-Wasm
/// spec, extended with `Interrupted` (host cancellation) and `Other`
/// (adapter escape hatch). Adapters MUST NOT introduce new arms.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrapCode {
    /// `unreachable` instruction executed.
    #[error("unreachable")]
    Unreachable,
    /// Load/store outside the addressable memory range.
    #[error("out of bounds memory access")]
    MemoryOutOfBounds,
    /// `table.get` / `table.set` / call_indirect outside the table.
    #[error("out of bounds table access")]
    TableOutOfBounds,
    /// `call_indirect` matched a slot whose func-type differs from the
    /// call's declared signature.
    #[error("indirect call type mismatch")]
    IndirectCallTypeMismatch,
    /// Integer division / remainder with a zero divisor.
    #[error("integer divide by zero")]
    IntegerDivideByZero,
    /// Signed division with `MIN / -1`, etc.
    #[error("integer overflow")]
    IntegerOverflow,
    /// `f32.trunc_*` / `f64.trunc_*` with a value that does not fit.
    #[error("invalid conversion to integer")]
    InvalidConversionToInteger,
    /// Reference / cast on a null `funcref` / `externref` / GC ref.
    #[error("null reference")]
    NullReference,
    /// `ref.cast` / `br_on_cast_*` failure (GC proposal).
    #[error("cast failure")]
    CastFailure,
    /// Ran out of native call-stack space.
    #[error("stack overflow")]
    StackOverflow,
    /// Host cancellation of an in-flight call.
    #[error("interrupted")]
    Interrupted,
    /// Adapter-specific trap; preserves the underlying message when
    /// the adapter cannot categorise it into one of the fixed arms.
    #[error("{0}")]
    Other(String),
}

/// The 9-arm error variant returned by every host operation.
///
/// The variants mirror the WIT `error` variant. `Trap` wraps a
/// [`TrapCode`] rather than a message so downstream callers can match
/// on it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Bytes did not parse as a valid Wasm module.
    #[error("malformed module: {0}")]
    Malformed(String),
    /// Module parsed but failed core-Wasm validation.
    #[error("invalid module: {0}")]
    Invalid(String),
    /// Module cannot be linked: imports do not match, etc.
    #[error("unlinkable module: {0}")]
    Unlinkable(String),
    /// Instantiation failed after linking (start function trap, memory
    /// init out of bounds, etc.).
    #[error("uninstantiable module: {0}")]
    Uninstantiable(String),
    /// Compile-time failure inside the adapter engine.
    #[error("compile error: {0}")]
    Compile(String),
    /// A trap during execution of guest code.
    #[error("trap: {0}")]
    Trap(#[source] TrapCode),
    /// The component asked for a core-Wasm feature the engine does
    /// not provide. Guests should surface this before instantiation.
    #[error("unsupported feature: {0}")]
    UnsupportedFeature(String),
    /// A handle presented to the host was stale, wrong kind, or never
    /// issued by this adapter.
    #[error("invalid handle")]
    InvalidHandle,
    /// Underlying I/O failed while reading/writing memory or module
    /// bytes.
    #[error("io error: {0}")]
    Io(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn trap_code_display() {
        assert_eq!(TrapCode::Unreachable.to_string(), "unreachable");
        assert_eq!(
            TrapCode::MemoryOutOfBounds.to_string(),
            "out of bounds memory access"
        );
        assert_eq!(TrapCode::StackOverflow.to_string(), "stack overflow");
        assert_eq!(
            TrapCode::Other("wasmtime: pulley trap #42".into()).to_string(),
            "wasmtime: pulley trap #42"
        );
    }

    #[test]
    fn error_display_wraps_trap() {
        let e = Error::Trap(TrapCode::IntegerDivideByZero);
        assert_eq!(e.to_string(), "trap: integer divide by zero");
    }

    #[test]
    fn error_display_flavors() {
        assert_eq!(
            Error::Malformed("bad magic".into()).to_string(),
            "malformed module: bad magic"
        );
        assert_eq!(
            Error::UnsupportedFeature("memory64".into()).to_string(),
            "unsupported feature: memory64"
        );
        assert_eq!(Error::InvalidHandle.to_string(), "invalid handle");
    }
}
