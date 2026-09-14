//! Server-side render pass for wasmos:ui.
//!
//! Per [D-008 §3][d-008], `wasmos-ui-ssr` mirrors
//! [`wasmos-ui-runtime`]'s session pattern with two structural
//! differences: the render actor is one-shot rather than long-lived,
//! and there is no outbound patch mpsc — SSR consumes exactly one
//! `snapshot()` call and never `subscribe-patches`.
//!
//! ## Pipeline
//!
//! For one mount request the render actor:
//!
//! 1. Capability-checks the request (same gate as the session runtime).
//! 2. Resolves + compiles the component via the shared
//!    [`ComponentCache`].
//! 3. Enters `store.run_concurrent(...)`, instantiates the world,
//!    calls `mount → metadata → snapshot`.
//! 4. Serializes the returned [`ViewSnapshot`] to HTML (via
//!    [`html::emit_html`]) and builds the [`ResumeDescriptor`].
//! 5. Calls guest `detach()` on the resource, exits.
//!
//! The capsule-side instance created at step 3 survives the render
//! actor's exit (per D-006 "first attach on unknown name creates the
//! instance"). The browser's later `hydrate()` re-opens a session
//! against the same instance by passing `MountRequest.instanceName =
//! descriptor.instanceName`; the capsule's `(name, scope)` registry
//! resolves it to the same instance.
//!
//! ## Wire shape
//!
//! Node identity is materialized in the HTML two ways per D-008 §1:
//!
//! - **Elements** carry `data-wnid="<node-id>"`.
//! - **Text nodes** are bracketed by comment markers
//!   `<!--wnid:X-->hello<!--/wnid:X-->`.
//!
//! The [`ResumeDescriptor`] JSON envelope carries a flat node-id table
//! matching document order. Both live in the emitted HTML page; the
//! browser hydrator uses the DOM walk to rebuild the patcher's
//! NodeCache without a snapshot round trip.
//!
//! [d-008]: ../../docs/decisions.md#d-008

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]

pub mod descriptor;
pub mod html;
pub mod protocol;
mod render;
mod runtime;
mod warm_pool;

pub use descriptor::{CapsuleAddress, NodeIdEntry, NodeKind, ResumeDescriptor, ViewDescriptor};
pub use render::{RenderedView, RetainPolicy};
pub use runtime::{SsrRuntime, SsrRuntimeBuilder};

// Re-export the shared substrate so consumers of the SSR crate keep a
// single import surface.
pub use wasmos_ui_runtime_core::{
    AllowAll, Attribute, BuildError, CapabilityChecker, CapabilityGrant, ComponentCache,
    ComponentResolver, DenialReason, ElementNode, FilesystemResolver, HostState, MountRequest,
    ResolveError, RuntimeError, SharedChecker, SharedResolver, ShutdownError, Subtree, TextNode,
    ViewMetadata, ViewNode, ViewParameter, ViewSnapshot,
};
