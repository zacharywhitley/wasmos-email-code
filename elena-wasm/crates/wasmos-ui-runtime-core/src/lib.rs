//! Shared engine/linker/component-cache substrate for wasmos:ui hosts.
//!
//! Extracted from `wasmos-ui-runtime` per [D-008 §3][d-008]. Both the
//! session-actor runtime (`wasmos-ui-runtime`) and the one-shot render
//! actor (`wasmos-ui-ssr`) depend on this crate so a single process
//! hosting both — the eventual Phase-3 capsule that renders on-demand —
//! pays wasmtime engine startup exactly once and shares one compiled
//! component cache.
//!
//! ## What lives here
//!
//! - The `wasmtime::component::bindgen!` invocation for the
//!   `browser-ui` world, plus re-exports of every wire type. Both the
//!   session actor and the SSR render actor need to talk the same
//!   WIT surface; extracting the bindgen keeps the two crates in
//!   lockstep with no drift.
//! - `HostState` — the per-`Store` bag of host data. Currently just
//!   the capability grant; Phase 3+ will add resource tables.
//! - `EngineBuilder` — construct a wasmtime `Engine` with the
//!   component-model + component-model-async flags we require.
//!   Both crates go through this so any future config change
//!   (memory limits, epoch interruption, WASI-preview2 imports, ...)
//!   lives in one place.
//! - `LinkerBuilder` — construct a `wasmtime::component::Linker<HostState>`.
//!   The `browser-ui` world declares no imports today, so the linker
//!   is empty; the builder is preserved as the seam where Phase-3
//!   host-provided imports will register.
//! - `ComponentCache` — a `moka::future::Cache` over
//!   [`ComponentImplementation`] values, keyed by ident string. Miss
//!   coalescing lets concurrent renders on the same component share
//!   one compile.
//! - `ComponentImplementation` — the D-019 polymorphic registry union.
//!   `Wasm` (portable component-model artefact), `Host` (Rust struct
//!   implementing [`HostComponent`], dispatched in-process), `Remote`
//!   (placeholder for a transport-backed variant). Mirrors the JS-side
//!   union in `packages/host-component/src/types.ts`.
//! - `ComponentResolver` / `FilesystemResolver` — resolve an ident to
//!   `.wasm` bytes. Feeds the `Wasm` variant.
//! - `CapabilityChecker` / `AllowAll` / `CapabilityGrant` — mount-time
//!   authority gate.
//! - `RevocationChannel` / `RevocationSignal` / `RevocationReason` /
//!   `SessionId` / `NodeId` — the D-013 §Follows-from revocation
//!   channel. Session actors subscribe to one shared channel per
//!   runtime and race the subscriber in the same `select!` as
//!   `fault_notify` and inbound commands. Signals carry an
//!   `origin: Option<NodeId>` so a cross-node overlay can distinguish
//!   locally-minted signals from peer-relayed ones.
//! - `transport::RevocationTransport` — the transport-agnostic seam a
//!   future WasmOS-side broadcast overlay implements to relay
//!   revocations across nodes; `transport::InProcessRevocationTransport`
//!   is the in-process reference impl (tests + template). See
//!   D-013 §Follows-from "Revocation channel".
//! - Error types shared across both crates: `BuildError`,
//!   `ResolveError`, `DenialReason`, `RuntimeError`, `ShutdownError`.
//!
//! ## What stays in `wasmos-ui-runtime`
//!
//! - The session actor loop, session table, sweeper, and
//!   `MountedSession` handle. Those are session-lifetime concerns; SSR
//!   never uses them.
//! - Audit events specific to session lifecycle
//!   (`CommandAccepted` / `CommandRejected` / `PatchGap` /
//!   `ViewDetached` / ...).
//!
//! ## What lives in `wasmos-ui-ssr`
//!
//! - The render actor (mount → metadata → snapshot → HTML+descriptor
//!   → detach).
//! - The HTML emitter that walks a `Subtree` and produces
//!   data-wnid-attributed HTML with comment-bracketed text nodes,
//!   per [D-008 §1][d-008].
//! - `SsrRuntime` — the top-level API a Node subprocess consumes.
//! - The `render-cli` binary (framed JSON stdio bridge).
//!
//! [d-008]: ../../docs/decisions.md#d-008

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]

pub mod bindings {
    //! `wasmtime::component::bindgen!` output for the `browser-ui`
    //! world. Consumers reach types via the crate-level re-exports
    //! below rather than reaching into `bindings::…` directly.
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "browser-ui",
        exports: { default: async },
        imports: { default: async },
    });
}

mod capability;
mod component_cache;
mod component_impl;
mod engine;
mod error;
mod host_state;
mod resolver;
mod revocation;
pub mod transport;

pub use capability::{
    AllowAll, CapabilityChecker, CapabilityGrant, ParameterSchemaChecker, SharedChecker,
};
pub use component_cache::ComponentCache;
pub use component_impl::{
    ComponentError, ComponentImplementation, HostComponent, HostValue, RemoteComponent,
};
pub use engine::{EngineBuilder, LinkerBuilder};
pub use error::{BuildError, DenialReason, ResolveError, RuntimeError, ShutdownError};
pub use host_state::HostState;
pub use resolver::{ComponentResolver, FilesystemResolver, SharedResolver};
pub use revocation::{
    NodeId, RevocationChannel, RevocationReason, RevocationSignal, RevocationSubscriber, SessionId,
};
pub use transport::{
    InProcessRevocationTransport, RevocationTransport, TransportError, TransportErrorKind,
    TransportFuture,
};

// Re-export WIT types so consumers don't reach into the `bindings`
// module. These are the wire shapes for the reactive view protocol.
pub use bindings::exports::wasmos::ui::reactive_view::{
    AppendChildOp, Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult,
    ElementNode, InsertBeforeOp, LeafValue, MountRequest, MoveNodeOp, PatchGapInfo, PatchOperation,
    PatchSet, PayloadField, PropertyValue, RemoveAttributeOp, RemoveClassTokenOp, RemoveNodeOp,
    ReplaceNodeOp, SetAttributeOp, SetClassTokenOp, SetPropertyOp, SetStateMarkerOp, SetTextOp,
    Subtree, TextNode, UiCommand, Version, ViewError, ViewId, ViewMetadata, ViewNode,
    ViewParameter, ViewSnapshot,
};

// Re-export the generated bindings entry-point so downstream crates
// that need to instantiate the world (both `wasmos-ui-runtime`'s
// session actor and `wasmos-ui-ssr`'s render actor) can share one
// bindgen output.
pub use bindings::{BrowserUi, BrowserUiPre};
