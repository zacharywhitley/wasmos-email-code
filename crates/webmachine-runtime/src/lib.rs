//! Phase 1 of the wasmtime embedding plan — the "hello-broker
//! pathfinder".
//!
//! # Purpose
//!
//! Prove end to end — with the smallest possible new surface — that a
//! `wasm32-wasip2` guest component's `webauthn-broker.assert(..)` call
//! reaches a Rust `impl Host` in THIS repo through wasmtime's embedded
//! component runtime.  A hardcoded stub reply is fine.  Do NOT touch
//! execd, do NOT wire the real `MachineWebauthnBroker`, do NOT modify
//! any existing test.  If this fails in isolation, Phase 2 (real
//! broker + async) is off the table until the underlying wiring
//! problem is understood.
//!
//! # Non-goals
//!
//! * Real crypto (Phase 2 wires `MachineWebauthnBroker`).
//! * Async host bindings (Phase 2 flips `bindgen!` to `async: true`
//!   because the real `HostWebauthnBroker::assert` is `async fn`).
//! * `catch_unwind` around every host call (Phase 3 — needed when
//!   dropping the subprocess boundary means one Host panic kills
//!   every cell in the exec).  Phase 1 runs one guest and exits.
//!
//! # Public API
//!
//! The two things a Phase 1 test constructs are:
//!
//! * [`Runtime`] — engine + linker with WASIp2 + broker host wired
//!   in.  Reused across many `run_component` calls.
//! * [`HostCtx`] — per-store state, holds the [`WasiCtx`] + resource
//!   table + the `Arc<dyn StubBroker>` the runtime dispatches to.
//!
//! Callers implement [`StubBroker`] to supply their own reply.
//! `HardcodedStub` is the trivial success-path implementation the
//! integration test uses.
//!
//! Phase 2 will replace `StubBroker` uses with `Arc<dyn
//! HostWebauthnBroker>` and flip the bindgen! macro to `async:
//! true`.  Nothing else about the outer shape should change.

mod engine;
mod host;
mod runtime;

pub use host::{HardcodedStub, HostCtx, StubBroker};
pub use runtime::{CapturedRun, Runtime};

// Deliberately NOT re-exporting `webmachine_webauthn` types — Phase 2
// will introduce the async-broker adapter and the surface should
// change there, not here.
