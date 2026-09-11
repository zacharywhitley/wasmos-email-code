//! `wasmos-compose` — native Rust implementation of the
//! `sys:compose/emit` interface (ADR-0030).
//!
//! ## Scope of this crate
//!
//! Owns the plan-v1 codec + emit-key derivation + (in a
//! follow-up slice) the static-linkage composer wrapping
//! `wac-graph` as a library. `get-artifact` / `check-cache`
//! are backed by `wasmos-artifact-cache` — this crate does
//! NOT own a second content-addressed store.
//!
//! **Composer library choice**: `wac-graph` is the library
//! used by the `wac` CLI. `plan.wit`'s `import-binding` docs
//! specifically name "the composer's wac-graph wiring loop"
//! as the intended integration point, so consuming
//! `wac-graph` as a library here matches the WIT-level design
//! rather than reinventing component-composition semantics.
//! We do **not** shell out to the `wac` CLI at any point —
//! that would fork the caller's dependency graph and defeat
//! the point of an in-process API.
//!
//! ## What lands in this slice
//!
//! - `plan` module — Rust structs mirroring
//!   `sys:compose/plan::plan-v1` plus canonical CBOR
//!   serialize/deserialize/validate/compute-digest.
//! - `emit_key` module — deterministic `emit-key`
//!   derivation per ADR-0030.
//! - `error` module — 1:1 Rust mirror of
//!   `sys:compose/types::error-code` + `error`.
//!
//! ## What lands next
//!
//! - `compose(&plan, &blobs) -> CompositionResult` — wraps
//!   `wac-graph` to lay a static composition per the plan.
//!   MVP supports `LinkageMode::Static` only; `Runtime`
//!   surfaces `EmitCompositionFailed` with a clear message
//!   until the `compose:dynlink` bridge is wired.
//! - `check_cache` + `get_artifact` shims delegating to
//!   `wasmos-artifact-cache`.
//! - A guest binding (`impl sys:compose/emit::Guest`) so the
//!   interface is reachable from wasm callers. Matches the
//!   pattern in `wasmos-artifact-cache` — native API first,
//!   guest binding second.
//!
//! ## Deferred (follow-on ADRs)
//!
//! - `LinkageMode::Runtime` via `crates/compose-dynlink-adapter`.
//! - Signature verification via `sys:compose/trust`.
//! - Emit-key stability across composer versions —
//!   see [`emit_key`] for the current schema-tag mechanism.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::missing_errors_doc)]

pub mod compose;
pub mod emit_key;
pub mod error;
pub mod native;
pub mod plan;

pub use compose::{compose, BlobProvider, CompositionResult};
pub use emit_key::derive_emit_key;
pub use error::{Error, ErrorCode};
pub use native::{compose_native, NativeCompositionOptions, PackageTypes};
pub use plan::{
    Capability, CapabilityLevel, ComponentId, ComponentSpec, DeterminismMode, Digest,
    ExplicitExport, ImportBinding, LinkageMode, PlanV1, Policy, ResourceLimits, SecretBinding,
};
