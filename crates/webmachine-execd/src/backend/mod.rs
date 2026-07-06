//! Per-cell execution backend abstraction.
//!
//! One [`crate::cell::Cell`] owns one `Box<dyn CellBackend>`.  The
//! backend is either a [`subprocess::SubprocessBackend`] (today's
//! `wasmtime run` / `ducklink run-tool` spawn) or an
//! [`embedded::EmbeddedBackend`] (in-process wasmtime via
//! [`webmachine_runtime::Runtime`]).
//!
//! The trait mirrors `CellManager`'s five load-bearing lifecycle
//! events (prepare / start / poll_exit / read_output / write_input)
//! plus `stop`, so `/v1/cells/*` HTTP handlers dispatch to a backend
//! without knowing which impl serves the cell.
//!
//! # Async shape
//!
//! `prepare`, `start`, `stop` are `async fn` — subprocess spawn/kill
//! is async today and embedded task-setup awaits Store/component
//! wiring.  `poll_exit`, `read_output`, `write_input` are sync
//! because they only touch mutex-guarded buffers (matching today's
//! `cell.rs`) — this keeps the axum handlers cheap.
//!
//! We use [`async_trait::async_trait`] because a `dyn CellBackend`
//! under `HashMap<String, Cell>` needs object-safe async fns and
//! stable Rust doesn't yet allow async-fn-in-trait for `dyn Trait`.
//!
//! # Byte-parity contract
//!
//! Every error string the trait's methods return MUST match today's
//! `cell.rs` verbatim so client-side error sniffing keeps working:
//!
//! * `write_input` on a non-interactive cell:
//!   `"cell is not interactive (no stdin channel)"`
//! * Other error strings are per-impl but MUST NOT drop diagnostic
//!   context — see [`subprocess::SubprocessBackend`] for the lift-and
//!   shift originals.

use async_trait::async_trait;
use webmachine_types::execution::{ExecutionRequest, StopReason};

pub mod embedded;
pub mod subprocess;

/// Returned by [`CellBackend::start`] — carries the identifier a
/// human or operator uses to correlate logs.
///
/// * `"pid-<n>"` — [`subprocess::SubprocessBackend`].
/// * `"task-<uuid>"` — [`embedded::EmbeddedBackend`].
#[derive(Debug, Clone)]
pub struct BackendHandle {
    pub runtime_id: String,
}

#[async_trait]
pub trait CellBackend: Send + Sync {
    /// Called from `CellManager::prepare` — one-time construction the
    /// backend needs before start.  Idempotent for safety (a second
    /// `prepare` on the same request is a no-op or harmless
    /// overwrite).
    async fn prepare(&mut self, req: &ExecutionRequest) -> Result<(), String>;

    /// Launch execution.  Subprocess: spawns the child; embedded:
    /// spawns a tokio task that drives
    /// [`webmachine_runtime::Runtime::run_batch_streaming`] and pipes
    /// stdio into the shared output buffer.  On return the cell is
    /// observably `Running`.
    async fn start(&mut self) -> Result<BackendHandle, String>;

    /// Non-blocking exit-code probe.  If the underlying unit has
    /// terminated, returns `Some(code)` and internally records the
    /// terminal state (so subsequent calls stay `Some(code)`).
    /// Returns `None` while still running.
    fn poll_exit(&mut self) -> Option<i32>;

    /// Return accumulated output bytes from offset `from` and the new
    /// total length.  Semantics identical to today's `Cell.output`
    /// slice — advancing offsets stream the tool's stdout/stderr.
    fn read_output(&self, from: usize) -> Result<(Vec<u8>, usize), String>;

    /// Deliver client input to the cell's stdin channel.  Returns the
    /// number of bytes written.  Backends that don't support stdin
    /// for this cell (batch subprocess, embedded in Phase 3) MUST
    /// return `Err("cell is not interactive (no stdin channel)")` —
    /// the exact string today's `cell.rs` uses so the HTTP surface is
    /// byte-identical.
    fn write_input(&self, data: &[u8]) -> Result<usize, String>;

    /// Terminate the backend.  Sends SIGKILL (subprocess) or bumps
    /// the engine's epoch + aborts the tokio task (embedded).
    async fn stop(&mut self) -> Result<(), String>;

    /// True iff [`Self::write_input`] is expected to succeed for this
    /// cell.  Used by `CellManager` for a fast-path check without
    /// probing.
    fn is_interactive(&self) -> bool;

    /// Structured stop reason once the backend has terminated.
    ///
    /// Returns `None` while still running or before any terminal
    /// transition.  Returns `Some(reason)` after `poll_exit` observes
    /// termination, `stop` was called, catch_unwind fired, or the
    /// outer deadline elapsed.  See
    /// [`webmachine_types::execution::StopReason`] for the classification.
    ///
    /// This is a snapshot getter — the backend owns the source of
    /// truth.  CellManager mirrors the value into `CellInfo.stop_reason`
    /// on `get()` / `list()` so the axum surface serves it without
    /// hitting the backend on every request.
    fn stop_reason(&self) -> Option<StopReason>;

    /// Backend-specific structured metadata for the debug endpoint.
    ///
    /// Returns a serde_json::Value with whatever the backend can
    /// cheaply expose without probing wasm-internal state:
    ///
    /// * SubprocessBackend: runtime_id, pid, interactive flag.
    /// * EmbeddedBackend: runtime_id, elapsed_ms since start,
    ///   resource_limits (memory cap, table cap), stop_reason if
    ///   terminated.
    ///
    /// The `backtrace` query parameter is a hint for the caller — if
    /// `true`, the backend SHOULD include the formatted trap backtrace
    /// if it has one.  In Phase 3 wasmtime backtraces are not
    /// captured at trap time (they live in the trap's error chain,
    /// which we discard by design after formatting).  A best-effort
    /// value is included when possible; Phase 4 will plumb the raw
    /// wasmtime::WasmBacktrace through.
    fn debug_info(&self, backtrace: bool) -> serde_json::Value;
}
