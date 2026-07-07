//! Phase 3 Stage 1 of the wasmtime embedding plan — enhance the
//! Phase 2 async host with the primitives execd's `EmbeddedBackend`
//! will consume in Stage 3.
//!
//! # What Phase 2 shipped
//!
//! * `bindgen!` with `imports: { default: async | trappable }` — the
//!   generated `Host` trait's methods are `async fn`.
//! * The Host impl on [`HostCtx`] calls `self.webauthn.assert(..)`
//!   on an `Arc<dyn HostWebauthnBroker>` supplied by the caller.
//! * DeviceKey ed25519 signing verified after crossing the wasm
//!   boundary.
//! * Host-stamped `machine_id` and `caller_session_id` — the guest
//!   cannot impersonate a different session or machine.
//! * Injected `now_ms` clock so tests can pin `issued_at_ms`.
//!
//! # What Phase 3 Stage 1 adds
//!
//! * [`Runtime::run_batch_streaming`] — sibling of `run_batch` that
//!   pipes stdout / stderr into caller-supplied `AsyncWrite` sinks
//!   (typically the write half of a `tokio::io::duplex` pair) and
//!   returns only the exit code.  Enables execd cells whose client
//!   is tailing stdout.
//! * [`CellResourceLimits`] — per-Store `ResourceLimiter` attached
//!   via `store.limiter(..)`.  Bounds guest `memory.grow` /
//!   `table.grow` per-cell.  Default 128 MiB memory / 10 tables.
//! * [`start_epoch_bumper`] — a `tokio::task` that periodically
//!   calls [`wasmtime::Engine::increment_epoch`] so long-running
//!   guests can cooperatively yield via
//!   [`Store::epoch_deadline_async_yield_and_update`](wasmtime::Store::epoch_deadline_async_yield_and_update).
//!   [`BatchInvocation::deadline_ticks`] opts in per-call.
//! * [`PtyStdin`] / [`PtyStdout`] / [`PtyStderr`] — newtype wrappers
//!   around wasmtime-wasi 45's `AsyncStdinStream` / `AsyncStdoutStream`
//!   that override `IsTerminal::is_terminal` to `true`.  Load-bearing
//!   for the DuckDB shell (and every other tty-checking cli-tool)
//!   when it runs inside an embedded wasmtime cell fed by a pty
//!   slave dup.
//!
//! # Public API surface
//!
//! * [`Runtime`] — engine + linker with WASIp2 (async) + broker host
//!   wired in.  Reused across many `run_batch` /
//!   `run_batch_streaming` calls.
//! * [`BatchInvocation`] — per-call parameters (broker, machine id,
//!   session id, env, injected clock, per-cell limits, deadline).
//! * [`CapturedRun`] — return value from `run_batch`.
//! * [`HostCtx`] — per-store state.  Callers usually don't touch
//!   this directly, but the struct is public so downstream (execd's
//!   `EmbeddedRuntime`) can build its own Store shapes if
//!   `run_batch`/`run_batch_streaming` don't cover them.
//! * [`CellResourceLimits`] — per-cell memory / table / instance
//!   caps.
//! * [`start_epoch_bumper`] — the shared ticker task builder.
//! * [`PtyStdin`], [`PtyStdout`], [`PtyStderr`] — pty stdio newtypes.
//!
//! # Phase 3 Stage 3 clippy gate
//!
//! `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`
//! on the production paths.  Test modules carry a scoped `#[allow]`.
//! Rationale: an unwrap on the host-side path is a panic; the
//! phase3-isolation-design "panic_containment" (b) requirement is
//! that Rust panics inside host futures are the highest-risk vector.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod component_cache;
mod engine;
mod epoch;
mod extension_loader;
mod host;
mod limits;
mod pty_stream;
mod runtime;

pub use component_cache::{
    CWASM_SIDECAR_SUBDIR, CacheKey, CachedComponent, ComponentCache, EngineFingerprint,
    default_engine_fingerprint,
};
pub use epoch::start_epoch_bumper;
pub use extension_loader::LoadedExtensionState;
pub use host::{HostCtx, NowMs, wit};
pub use limits::CellResourceLimits;
pub use pty_stream::{PtyStderr, PtyStdin, PtyStdout};
pub use runtime::{BatchInvocation, CapturedRun, Runtime};

// Re-export the async broker trait + concrete dispatcher so a Phase
// 3 execd `EmbeddedRuntime` doesn't need to depend on
// webmachine-webauthn separately just to name the trait bound.
pub use webmachine_webauthn::{HostWebauthnBroker, MachineWebauthnBroker};

// Re-export the vendored duck-extensions surface so a Phase 3 execd
// `EmbeddedBackend` doesn't need to depend on
// webmachine-duck-extensions separately just to build the
// `BatchInvocation::with_extension_loader` argument types.
pub use webmachine_duck_extensions::{
    ContentStore, ContentDigest, ExtensionCatalog, ExtensionEntry, LoaderError, StoreError,
};
