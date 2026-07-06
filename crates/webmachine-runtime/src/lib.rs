//! Phase 2 of the wasmtime embedding plan — async host + real
//! `MachineWebauthnBroker`.
//!
//! # Purpose
//!
//! Phase 1 shipped a synchronous stub `Host` that fabricated an
//! assertion.  Phase 2 replaces every load-bearing piece of that
//! stub with the real thing:
//!
//! * `bindgen!` is now `imports: { default: async | trappable }` —
//!   the generated `Host` trait's methods are `async fn`.
//! * The Host impl on [`HostCtx`] calls `self.webauthn.assert(..)`
//!   on an `Arc<dyn HostWebauthnBroker>` supplied by the caller.
//! * The DeviceKey path exercises a real ed25519 signing key held
//!   inside the webauthn broker, and the load-bearing integration
//!   test verifies the resulting signature AFTER it has crossed the
//!   wasm boundary.
//! * Two host-stamped identity fields — `machine_id` and
//!   `caller_session_id` — that the Host impl OVERWRITES onto every
//!   `AssertRequest` before dispatch, so a hostile guest cannot
//!   impersonate a different session or machine (the "host-stamped;
//!   guest input is ignored" contract in wit/webauthn-broker.wit).
//! * An injected `now_ms` clock so tests can pin `issued_at_ms`.
//!
//! # Public API
//!
//! * [`Runtime`] — engine + linker with WASIp2 (async) + broker host
//!   wired in.  Reused across many `run_batch` calls.
//! * [`BatchInvocation`] — per-call parameters (broker, machine id,
//!   session id, env, injected clock).
//! * [`HostCtx`] — per-store state.  Callers usually don't touch
//!   this directly — `Runtime::run_batch` builds it — but the
//!   struct is public so downstream (Phase 3's execd
//!   `EmbeddedRuntime`) can build its own Store shapes if the
//!   `run_batch` surface doesn't cover them.
//!
//! Phase 3 will add a streaming `run_interactive` variant for
//! cli-tools (batch pathfinder is one-shot).  Nothing about
//! `Runtime`/`HostCtx`/`BatchInvocation` should churn there —
//! `run_interactive` is additive.

mod engine;
mod epoch;
mod host;
mod limits;
mod pty_stream;
mod runtime;

pub use epoch::start_epoch_bumper;
pub use host::{HostCtx, NowMs, wit};
pub use limits::CellResourceLimits;
pub use pty_stream::{PtyStderr, PtyStdin, PtyStdout};
pub use runtime::{BatchInvocation, CapturedRun, Runtime};

// Re-export the async broker trait + concrete dispatcher so a Phase
// 3 execd `EmbeddedRuntime` doesn't need to depend on
// webmachine-webauthn separately just to name the trait bound.
pub use webmachine_webauthn::{HostWebauthnBroker, MachineWebauthnBroker};
