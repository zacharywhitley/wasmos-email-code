//! Component Model validation.
//!
//! Runs `wasmparser::Validator` in lockstep with the parser and lifts
//! its output into WasmCM's `ValidationError` type. Also implements the
//! `Sink` / `Diagnostics` accumulator that lets `wasmcm inspect` bail
//! fast while `wasmcm validate` accumulates.
//!
//! Status: error and sink scaffold only. Milestone 1 populates the
//! actual validation glue — see `docs/milestones/M1-parser-validator-ir.md`.

#![no_std]
extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::ops::ControlFlow;
use wasmcm_loc::Location;

mod glue;

pub use glue::{v01_features, validate, SectionCounts, ValidationReport};

/// Result type for the validator.
pub type ValidateResult<T> = core::result::Result<T, ValidationError>;

/// A validation-time error. Structurally correct input that violated a
/// Component Model semantic rule.
#[derive(thiserror::Error, Debug, Clone)]
#[error("{kind:?} at {loc:?}")]
pub struct ValidationError {
    /// The specific rule that was violated.
    pub kind: ValidationErrorKind,
    /// Where in the binary the violation occurred.
    pub loc: Location,
    /// Handle back into the parsed IR, if the offending construct was
    /// already recorded during parsing.
    pub construct: Option<ConstructRef>,
}

/// Handle back into the parsed IR — index into `wasmcm_ir::Component`'s
/// arenas. Kept opaque here (the `wasmcm-ir` dep is deliberately absent
/// from this crate) so validation errors can be constructed before the
/// IR is fully materialized.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ConstructRef {
    /// Index into `Component::types`.
    Type(u32),
    /// Index into `Component::canon`.
    Canon(u32),
    /// Index into `Component::imports`.
    Import(u32),
    /// Index into `Component::exports`.
    Export(u32),
    /// Index into `Component::core_instances`.
    CoreInstance(u32),
    /// Index into `Component::component_instances`.
    Instance(u32),
    /// Index into `Component::aliases`.
    Alias(u32),
}

/// Categorized validation failures. See
/// `docs/milestones/m1-artifacts/design-error-model.md`.
#[derive(thiserror::Error, Debug, Clone)]
pub enum ValidationErrorKind {
    /// Index into some sort's index space was out of bounds.
    #[error("undefined {sort} index {idx} (index space size {size})")]
    IndexOutOfBounds {
        /// Sort name (e.g. `"func"`, `"type"`).
        sort: &'static str,
        /// The offending index.
        idx: u32,
        /// Current size of that index space.
        size: u32,
    },
    /// Two types were expected to match and did not.
    #[error("type mismatch: expected {expected}, got {found}")]
    TypeMismatch {
        /// Short display of the expected type.
        expected: String,
        /// Short display of the actual type.
        found: String,
    },
    /// An import's externdesc kind did not agree with what was supplied.
    #[error("externdesc kind mismatch: declared {declared}, resolved {actual}")]
    ExternKindMismatch {
        /// Kind as declared in the import.
        declared: &'static str,
        /// Kind actually provided.
        actual: &'static str,
    },
    /// Two canon options conflicted.
    #[error("canonopt conflict: {a} and {b} cannot coexist")]
    CanonOptConflict {
        /// First option tag.
        a: &'static str,
        /// Second option tag.
        b: &'static str,
    },
    /// The same canon option appeared more than once.
    #[error("duplicate canonopt {0}")]
    CanonOptDuplicate(&'static str),
    /// `own<T>` / `borrow<T>` referenced a non-resource type.
    #[error("resource type expected for {what}, got non-resource typeidx {idx}")]
    NotAResource {
        /// Location description (`"own"`, `"borrow"`, `"resource.new"`, …).
        what: &'static str,
        /// The offending typeidx.
        idx: u32,
    },
    /// `record` type had zero fields.
    #[error("record must be non-empty")]
    EmptyRecord,
    /// `flags` type had 0 or more than 32 labels.
    #[error("flags label count {0} out of range 1..=32")]
    FlagsArity(u32),
    /// A duplicate label appeared in `record` / `variant` / `flags` / `enum`.
    #[error("duplicate label {0}")]
    DuplicateLabel(String),
    /// Component uses a Preview-3 / gated feature not enabled in v0.1.
    #[error("unsupported feature in v0.1: {0}")]
    UnsupportedFeature(FeatureGate),
    /// Outer alias `ct` walked past the enclosing scope stack.
    #[error("outer alias `ct={ct}` escapes scope stack (depth {depth})")]
    OuterAliasEscapes {
        /// `ct` value from the alias.
        ct: u32,
        /// Depth of the enclosing scope stack.
        depth: u32,
    },
    /// Root-level component import of a *component* type. Wasmtime's
    /// Component API does not implement this shape, and the wasmtime WAST
    /// sweep asserts it as invalid. The bare CM binary spec does not ban
    /// it; we mirror wasmtime's stricter rule so v0.1 wasmcm matches
    /// wasmtime on the shared WAST corpus. See
    /// `misc_testsuite/component-model/restrictions.wast:1`.
    #[error("root-level component imports are not supported (import `{name}`)")]
    RootLevelComponentImport {
        /// Name of the offending root import.
        name: String,
    },
    /// Root-level component export whose sort is a *component*. Same
    /// wasmtime-only rule as [`Self::RootLevelComponentImport`]. See
    /// `misc_testsuite/component-model/restrictions.wast:5`.
    #[error("exporting a component from the root component is not supported (export `{name}`)")]
    RootLevelComponentExport {
        /// Name of the offending root export.
        name: String,
    },
    /// Root-level export re-projects an *imported* function. Wasmtime
    /// has never implemented this shape (it would require synthesising a
    /// trampoline for the imported host func) and rejects it during
    /// validation. See `misc_testsuite/component-model/import.wast:1`.
    #[error(
        "component export `{name}` is a reexport of an imported function which is not implemented"
    )]
    ReexportOfImportedFunc {
        /// Name of the offending re-export.
        name: String,
    },
    /// Anything else, with a message. Prefer a specific variant when
    /// the category is known.
    #[error("{0}")]
    Other(String),
}

/// Named gated features the v0.1 validator rejects.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FeatureGate {
    /// Preview-3 async surface (streams, futures, tasks, waitables, …).
    Async,
    /// Preview-3 thread scheduling primitives.
    Threads,
    /// Preview-3 shared-everything threads.
    SharedThreads,
    /// Error-context handles.
    ErrorContext,
    /// `value` section and component-level `start`.
    Value,
    /// `map<K,V>` defvaltype.
    Map,
    /// Fixed-length `list<T,N>` defvaltype.
    FixedLengthList,
    /// Preview-3 GC-specific canonical ABI extensions (`CM_GC`).
    Gc,
}

impl core::fmt::Display for FeatureGate {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = match self {
            Self::Async => "async",
            Self::Threads => "threads",
            Self::SharedThreads => "shared-everything threads",
            Self::ErrorContext => "error-context",
            Self::Value => "value section / start",
            Self::Map => "map<K,V>",
            Self::FixedLengthList => "list<T, N>",
            Self::Gc => "component-model GC ABI",
        };
        f.write_str(s)
    }
}

/// Accumulator for validation diagnostics. Used by
/// [`AccumulateSink`]; [`BailSink`] discards it.
#[derive(Debug, Default)]
pub struct Diagnostics {
    errors: Vec<ValidationError>,
    /// Stop after N errors. `None` = unbounded.
    pub budget: Option<usize>,
}

impl Diagnostics {
    /// Construct an empty accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of collected errors.
    #[must_use]
    pub fn error_count(&self) -> usize {
        self.errors.len()
    }

    /// Whether any error has been recorded.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// Consume and return the errors.
    #[must_use]
    pub fn into_errors(self) -> Vec<ValidationError> {
        self.errors
    }
}

/// Pluggable strategy for how the validator reports errors.
///
/// The validator is written once, parameterized on `&mut dyn Sink`.
/// `wasmcm inspect` supplies [`BailSink`] to abort on first error;
/// `wasmcm validate` supplies [`AccumulateSink`] to gather many.
pub trait Sink {
    /// Report an error. Return `ControlFlow::Break(())` to stop the
    /// validator; `ControlFlow::Continue(())` to keep going.
    fn report(&mut self, e: ValidationError) -> ControlFlow<()>;
}

/// Bail on the first reported error.
pub struct BailSink;

impl Sink for BailSink {
    fn report(&mut self, _e: ValidationError) -> ControlFlow<()> {
        ControlFlow::Break(())
    }
}

/// Accumulate errors up to `diagnostics.budget`, then bail.
pub struct AccumulateSink {
    /// Underlying accumulator.
    pub diagnostics: Diagnostics,
}

impl AccumulateSink {
    /// Construct a new accumulator sink.
    #[must_use]
    pub fn new() -> Self {
        Self {
            diagnostics: Diagnostics::new(),
        }
    }
}

impl Default for AccumulateSink {
    fn default() -> Self {
        Self::new()
    }
}

impl Sink for AccumulateSink {
    fn report(&mut self, e: ValidationError) -> ControlFlow<()> {
        self.diagnostics.errors.push(e);
        match self.diagnostics.budget {
            Some(n) if self.diagnostics.errors.len() >= n => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    }
}
