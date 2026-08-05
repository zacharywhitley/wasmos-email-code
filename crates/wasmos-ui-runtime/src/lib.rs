//! Reactive view session manager for wasmos:ui.
//!
//! Hosts guest components implementing `wasmos:ui/reactive-view-provider`
//! on wasmtime. See `PLAN.md` §13 step 5 and the "Runtime architecture
//! design" report for the concurrency model and lifecycle contract.
//!
//! ## Model
//!
//! - One shared `wasmtime::Engine` per `UiRuntime`.
//! - One `wasmtime::Store<HostState>` per mounted view session, driven
//!   by a dedicated tokio task that stays inside a single
//!   `store.run_concurrent(...)` closure for the session's lifetime so
//!   the guest's `spawn_local` writer pump can keep making progress.
//! - Compiled components cached in a `moka::future::Cache` keyed by
//!   canonical ident, indefinite TTL.
//! - Policy injected via three traits: [`ComponentResolver`],
//!   [`CapabilityChecker`], [`AuditSink`]. Sensible defaults ship
//!   for each so a Phase 1 demo can call `UiRuntime::builder().build()`
//!   without configuration.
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
//! No remote transport — the runtime is in-process and `MountedSession`
//! is the caller surface. No capability rebinding on migration. No
//! live-query integration. No patch coalescing. Mount-time capability
//! check only; per-projection permissions are Phase 3+.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]

use crate::capability::CapabilityGrant;

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "browser-ui",
        exports: { default: async },
        imports: { default: async },
    });
}

mod audit;
mod capability;
mod error;
mod resolver;
mod runtime;
mod session;

pub use audit::{AuditEvent, AuditSink, DetachReason, NullSink, SharedSink, TracingSink};
pub use capability::{AllowAll, CapabilityChecker, CapabilityGrant as Grant, SharedChecker};
pub use error::{BuildError, DenialReason, ResolveError, RuntimeError, ShutdownError};
pub use resolver::{ComponentResolver, FilesystemResolver, SharedResolver};
pub use runtime::{MountedSession, UiRuntime, UiRuntimeBuilder};

// Re-export WIT types so consumers don't reach into the `bindings`
// module. These are the wire shapes for the reactive view protocol.
// Types live under `exports::wasmos::ui::reactive_view` because the
// world only exports the interface (no import).
pub use bindings::exports::wasmos::ui::reactive_view::{
    Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
    LeafValue, MountRequest, PatchGapInfo, PatchOperation, PatchSet, PayloadField,
    PropertyValue, RemoveAttributeOp, RemoveClassTokenOp, RemoveNodeOp, ReplaceNodeOp,
    SetAttributeOp, SetClassTokenOp, SetPropertyOp, SetStateMarkerOp, SetTextOp, Subtree,
    TextNode, UiCommand, Version, ViewError, ViewId, ViewMetadata, ViewNode, ViewParameter,
    ViewSnapshot, InsertBeforeOp, AppendChildOp, MoveNodeOp,
};

/// Per-`Store` host state.
///
/// Because the wasmos:ui/types import interface has no functions, the
/// host state is (currently) just the capability grant we carry along
/// for audit and diagnostics. Phase 3+ will add resource tables here
/// for any host-owned resource types the WIT surface eventually gains.
pub struct HostState {
    #[allow(dead_code)]
    grant: CapabilityGrant,
}

impl HostState {
    pub(crate) fn new(grant: CapabilityGrant) -> Self {
        Self { grant }
    }
}

// The `browser-ui` world only exports `wasmos:ui/reactive-view`; it
// declares no imports, so no `Host` trait needs implementing.
