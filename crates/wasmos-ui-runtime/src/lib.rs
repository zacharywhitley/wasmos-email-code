//! Reactive view session manager for wasmos:ui.
//!
//! Hosts guest components implementing `wasmos:ui/reactive-view-provider`
//! on wasmtime. See `PLAN.md` §13 step 5 and the "Runtime architecture
//! design" report for the concurrency model and lifecycle contract.
//!
//! ## Model
//!
//! - One shared `wasmtime::Engine` per `UiRuntime` (via
//!   `wasmos-ui-runtime-core`'s `EngineBuilder`).
//! - One `wasmtime::Store<HostState>` per mounted view session, driven
//!   by a dedicated tokio task that stays inside a single
//!   `store.run_concurrent(...)` closure for the session's lifetime so
//!   the guest's `spawn_local` writer pump can keep making progress.
//! - Compiled components cached in a `wasmos_ui_runtime_core::ComponentCache`,
//!   shared with any co-hosted `wasmos-ui-ssr` render actor.
//! - Policy injected via three traits: `ComponentResolver`,
//!   `CapabilityChecker`, [`AuditSink`]. Sensible defaults ship
//!   for each so a Phase 1 demo can call `UiRuntime::builder().build()`
//!   without configuration.
//!
//! ## D-008 extraction (Phase 2)
//!
//! Per D-008 §3, the engine + linker + resolver + component-cache
//! bootstrap moved to [`wasmos-ui-runtime-core`]. This crate re-exports
//! its public surface verbatim so consumers of `wasmos-ui-runtime`
//! don't have to change any imports. New code that touches only the
//! substrate (SSR render actor, future Phase-3 capsule host) depends
//! on `wasmos-ui-runtime-core` directly.
//!
//! ## Phase 1 scope
//!
//! Honors `mount-request.continuation` as an opaque pass-through: the
//! runtime forwards the descriptor verbatim to the guest's `mount`
//! call and audits the attempt (see [`AuditEvent::ContinuationAttempt`]),
//! but does not verify the descriptor itself — verification is a
//! capsule-side concern (guests return `invalid-continuation` if the
//! descriptor is unknown, which surfaces to callers as
//! [`ViewError::InvalidContinuation`]). Phase 4 will add wasmos-continuity
//! integration to sign descriptors before they cross the wire.
//!
//! ## Revocation channel (D-013 §Follows-from, shipped 2026-08-08)
//!
//! Every `UiRuntime` owns one [`RevocationChannel`] — a
//! `tokio::sync::watch`-backed broadcast. Every mounted session actor
//! subscribes to it at spawn time and races the subscriber in the
//! same `select!` as the existing `fault_notify` and inbound command
//! channel:
//!
//! - Publishers call [`UiRuntime::revoke_grant`] (or hold a channel
//!   clone via [`UiRuntime::revocation_channel`]) with a
//!   [`SessionId`] and a structured [`RevocationReason`].
//! - The actor whose id matches drains its inflight-command map to
//!   synthetic `Rejected { code: "authority-revoked" }` results,
//!   audits [`AuditEvent::RevocationExecuted`], and detaches with
//!   [`DetachReason::Revoked`]. Every other actor sees the same
//!   event, filters on the id mismatch, and keeps looping.
//! - A revocation published between `subscribe` and the actor's
//!   first `select!` tick is caught by a pre-loop snapshot check.
//! - Repeated revocations of the same id are idempotent — the audit
//!   event fires exactly once per actor.
//!
//! Not in scope in this landing: cross-node revocation (a Phase-5+
//! WasmOS-side broadcast overlay composes on top), synchronous
//! `revoke_and_await()` semantics (add when a consumer needs it),
//! and any WIT wire change — the wire's existing
//! `command-result::rejected(code, message)` variant already
//! round-trips the new code.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]

mod audit;
mod runtime;
mod session;

pub use audit::{AuditEvent, AuditSink, DetachReason, NullSink, SharedSink, TracingSink};
pub use runtime::{MountedSession, UiRuntime, UiRuntimeBuilder};

// Re-export the shared substrate so downstream consumers keep a
// single import path. `wasmos-ui-runtime-core` is a Phase-2 extract
// per D-008 §3; before the extract these types lived here.
pub use wasmos_ui_runtime_core::{
    AllowAll, BuildError, CapabilityChecker, CapabilityGrant as Grant, ComponentResolver,
    DenialReason, FilesystemResolver, HostState, ParameterSchemaChecker, ResolveError,
    RevocationChannel, RevocationReason, RevocationSignal, RevocationSubscriber, RuntimeError,
    SessionId, SharedChecker, SharedResolver, ShutdownError,
};

// Re-export WIT types so consumers don't reach into the `bindings`
// module. These live under `wasmos_ui_runtime_core::bindings::…`; the
// re-export here preserves the pre-extract import path.
pub use wasmos_ui_runtime_core::{
    Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
    LeafValue, MountRequest, PatchGapInfo, PatchOperation, PatchSet, PayloadField,
    PropertyValue, RemoveAttributeOp, RemoveClassTokenOp, RemoveNodeOp, ReplaceNodeOp,
    SetAttributeOp, SetClassTokenOp, SetPropertyOp, SetStateMarkerOp, SetTextOp, Subtree,
    TextNode, UiCommand, Version, ViewError, ViewId, ViewMetadata, ViewNode, ViewParameter,
    ViewSnapshot, InsertBeforeOp, AppendChildOp, MoveNodeOp,
};

