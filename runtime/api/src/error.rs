//! Runtime error taxonomy (ADR §16).
//!
//! `wasmtime::Result<T>` is the single largest leak surface in the
//! Phase 0 inventory — ~500 sites across the six peer repos. This
//! module defines the wasmos-owned replacement. Adapters translate
//! runtime-specific errors into these variants; runtime-specific
//! diagnostic metadata is preserved in [`RuntimeInternalError`]
//! without leaking the underlying type.

use std::borrow::Cow;

use thiserror::Error;

use crate::capability::CapabilityId;

/// Canonical Result type for the wasmos runtime API. Every fallible
/// method on the [`crate::Runtime`] trait — and every method on any
/// type owned by the trait — returns `RuntimeResult<T>`, never
/// `wasmtime::Result<T>` or `anyhow::Result<T>`.
///
/// The `Ok` variant carries a value; the `Err` variant is
/// [`RuntimeError`] (see the taxonomy below). Consumers layer their
/// own error type on top via `#[from]` or manual mapping — the runtime
/// API deliberately does not force `anyhow`.
pub type RuntimeResult<T> = Result<T, RuntimeError>;

/// The runtime-error taxonomy. Every variant is a *category* — the
/// specific runtime that produced the error is opaque to the consumer
/// unless they explicitly unwrap [`RuntimeError::Internal`].
///
/// ADR §16 lists the required variants; a few are folded here (e.g.
/// [`CompilationError`] carries both parse-level and validate-level
/// diagnostics). The taxonomy is intentionally coarse — consumers who
/// want a finer-grained match downcast the `Internal` arm.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// The runtime could not compile the component/module. Includes
    /// parse errors, WIT-mismatch, and wasm-validation failures.
    #[error("compilation failed: {0}")]
    Compilation(#[from] CompilationError),

    /// Compilation succeeded but instantiation could not proceed —
    /// typically a missing import, a resource-limit trip during
    /// initialisation, or a trap in the guest's `start` function.
    #[error("instantiation failed: {0}")]
    Instantiation(#[from] InstantiationError),

    /// The guest executed but trapped. Distinct from
    /// [`InstantiationError`] — this variant is for traps *during*
    /// invocation, not before it.
    #[error("guest trapped: {0}")]
    Trap(#[from] TrapError),

    /// A host import required by the component/module was not
    /// registered with the runtime. Distinct from
    /// [`CapabilityUnavailable`](Self::CapabilityUnavailable) — that
    /// arm is for capability declarations; this arm is for a specific
    /// WIT interface/method that a component named but the runtime
    /// does not know how to satisfy.
    #[error("missing import: {0}")]
    MissingImport(#[from] MissingImportError),

    /// The runtime does not provide a capability the caller requires.
    /// Distinct from [`MissingImport`](Self::MissingImport) — that arm
    /// is for specific WIT imports; this arm is for the capability
    /// negotiation surface (ADR §12-13).
    #[error("required capability unavailable: {0}")]
    CapabilityUnavailable(#[from] CapabilityError),

    /// A configured [`crate::ExecutionLimits`] bound was exceeded —
    /// memory, table elements, deadline, fuel (where the runtime
    /// implements it). Covers girder's `ResourceLimiter` trips and
    /// wasmos's `StoreLimits` trips.
    #[error("resource limit exceeded: {0}")]
    ResourceLimit(#[from] ResourceLimitError),

    /// The operation was cancelled — either by an epoch-interruption
    /// deadline (girder's `set_epoch_deadline` + `UpdateDeadline::Yield`
    /// pattern) or by an explicit cancellation token.
    #[error("cancelled")]
    Cancelled,

    /// Runtime-specific diagnostic passthrough. Preserves the runtime
    /// name (e.g. `"wasmtime"`), an optional runtime-native error code,
    /// and the message. Consumers who need to condition on
    /// runtime-specific behaviour downcast here — with the understanding
    /// that doing so couples them to a runtime implementation.
    #[error("runtime-internal error [{}]: {}", .0.runtime, .0.message)]
    Internal(#[from] RuntimeInternalError),

    /// The guest called `wasi:cli/exit.exit` (or the legacy
    /// `wasi_snapshot_preview1::proc_exit`) with the given status
    /// code. This is a NORMAL termination for a wasip1/wasip2 CLI
    /// module — not a trap that indicates broken guest state.
    /// Adapters that observe wasi's I32Exit trap classification
    /// surface it here so consumers can recover the exit code
    /// without downcasting a runtime-specific error type.
    ///
    /// Motivating workload: fiji-shell's `execute_via_start`, which
    /// calls the libjvm `_start` export and needs to catch the JVM's
    /// `System.exit(rc)` → wasi proc_exit(rc) trap.
    #[error("wasi exit: {0}")]
    WasiExit(i32),
}

impl RuntimeError {
    /// Construct an ad-hoc error with a message — the direct
    /// replacement for `wasmtime::Error::msg(fmt!)` (~30+ sites across
    /// the six inventoried repos).
    ///
    /// Emits an [`RuntimeError::Internal`] variant tagged with the
    /// runtime name `"unspecified"` — adapters should prefer their own
    /// tagged variant. Consumers should reserve this for
    /// truly-nowhere-else-fits errors.
    pub fn msg(message: impl Into<Cow<'static, str>>) -> Self {
        RuntimeError::Internal(RuntimeInternalError {
            runtime: Cow::Borrowed("unspecified"),
            code: None,
            message: message.into(),
        })
    }
}

/// Compilation-time error. Adapters translate their runtime-specific
/// parse/validate errors into a single message + optional structured
/// diagnostic (WIT interface, module path).
#[derive(Debug, Error)]
#[error("{message}")]
pub struct CompilationError {
    /// Human-readable message. Carries whatever the runtime's own
    /// compilation error said.
    pub message: String,
    /// Optional WIT interface or module path the error is anchored to.
    /// Adapters populate when available; consumers ignore when `None`.
    pub anchor: Option<String>,
}

impl CompilationError {
    /// Construct with just a message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            anchor: None,
        }
    }
    /// Attach an anchor.
    pub fn with_anchor(mut self, anchor: impl Into<String>) -> Self {
        self.anchor = Some(anchor.into());
        self
    }
}

/// Instantiation-time error. Distinct from `MissingImportError` —
/// this arm covers post-import-resolution failures (start-function
/// traps, resource-table initialisation trips).
#[derive(Debug, Error)]
#[error("{message}")]
pub struct InstantiationError {
    /// Human-readable message.
    pub message: String,
}

impl InstantiationError {
    /// Construct with a message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// A trap raised during guest execution. `message` is the runtime's
/// own trap-code stringification (e.g. `"wasm trap: unreachable"`);
/// `backtrace` is a rendered stack trace when the adapter has one
/// available (wasmos uses `wasmtime::WasmBacktrace` — that surface
/// stays behind the adapter).
#[derive(Debug, Error)]
#[error("{message}")]
pub struct TrapError {
    /// Runtime's own trap-code description.
    pub message: String,
    /// Optional rendered backtrace. Adapters that don't have one
    /// leave `None`; the wasmos runtime API does not require a
    /// backtrace to be present.
    pub backtrace: Option<String>,
}

impl TrapError {
    /// Construct with a message only.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            backtrace: None,
        }
    }
    /// Attach a backtrace.
    pub fn with_backtrace(mut self, backtrace: impl Into<String>) -> Self {
        self.backtrace = Some(backtrace.into());
        self
    }
}

/// A host import a component required was not registered with the
/// runtime. Carries the WIT interface name and (when the runtime
/// reports it) the specific function.
#[derive(Debug, Error)]
#[error("missing import '{interface}'{}", .method.as_ref().map(|m| format!(".{m}")).unwrap_or_default())]
pub struct MissingImportError {
    /// The WIT interface name (e.g. `"wasi:filesystem/types@0.2.0"`).
    pub interface: String,
    /// The specific method within the interface, when the runtime
    /// reports it. `None` means the whole interface is unresolved.
    pub method: Option<String>,
}

impl MissingImportError {
    /// Construct for an interface with no specific method.
    pub fn interface(interface: impl Into<String>) -> Self {
        Self {
            interface: interface.into(),
            method: None,
        }
    }
    /// Construct for a specific method within an interface.
    pub fn method(interface: impl Into<String>, method: impl Into<String>) -> Self {
        Self {
            interface: interface.into(),
            method: Some(method.into()),
        }
    }
}

/// A capability required by the caller (via
/// [`crate::RuntimeConfig::required_capabilities`] or per-load
/// declaration) is not offered by the runtime. Carries the required
/// capability plus a snapshot of what IS available for the
/// user-facing error message (ADR §57).
#[derive(Debug, Error)]
#[error("required capability '{required}' unavailable")]
pub struct CapabilityError {
    /// The capability the caller needed but the runtime does not
    /// provide.
    pub required: CapabilityId,
    /// Snapshot of the capabilities the runtime does provide, for a
    /// diagnostic-friendly "here's what you have" message.
    pub available: Vec<CapabilityId>,
}

impl CapabilityError {
    /// Construct with a required capability and the current runtime
    /// capability set.
    pub fn new(required: CapabilityId, available: Vec<CapabilityId>) -> Self {
        Self {
            required,
            available,
        }
    }
}

/// A configured [`crate::ExecutionLimits`] bound was exceeded.
#[derive(Debug, Error)]
pub enum ResourceLimitError {
    /// Guest tried to grow memory past the configured `memory_bytes`
    /// cap. Corresponds to girder's `ResourceLimiter::memory_growing`
    /// returning `false`.
    #[error("memory limit exceeded: requested {requested} bytes, cap {cap} bytes")]
    Memory {
        /// Bytes the guest asked for.
        requested: u64,
        /// Bytes the runtime was configured to allow.
        cap: u64,
    },
    /// Guest tried to grow a table past the configured
    /// `table_elements` cap.
    #[error("table limit exceeded: requested {requested} elements, cap {cap}")]
    Table {
        /// Elements the guest asked for.
        requested: u32,
        /// Elements the runtime was configured to allow.
        cap: u32,
    },
    /// Execution ran past the configured `execution_deadline`.
    #[error("execution deadline exceeded")]
    Deadline,
    /// Fuel-consuming runtimes: the fuel budget was exhausted.
    /// Runtimes that do not implement fuel never emit this variant.
    #[error("fuel exhausted")]
    Fuel,
}

/// Runtime-implementation-specific diagnostic passthrough. When a
/// wasmtime adapter cannot express an error through the other
/// variants, it emits this — preserving the runtime name and the
/// original message but NOT the underlying `wasmtime::Error` type,
/// which stays behind the adapter boundary.
///
/// Consumers who match on `runtime == "wasmtime"` accept explicit
/// coupling to that implementation.
#[derive(Debug, Error)]
#[error("[{runtime}] {message}")]
pub struct RuntimeInternalError {
    /// Runtime name — e.g. `"wasmtime"`, `"wamr"`. `"unspecified"`
    /// for [`RuntimeError::msg`] emissions that don't name a specific
    /// runtime.
    pub runtime: Cow<'static, str>,
    /// Optional runtime-native error code (a wasmtime error kind, a
    /// WAMR error number, etc.). Format is per-runtime.
    pub code: Option<String>,
    /// Human-readable message.
    pub message: Cow<'static, str>,
}
