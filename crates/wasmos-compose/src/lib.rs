//! `wasmos-compose` — native Rust implementation of the
//! `sys:compose/emit` interface (ADR-0030).
//!
//! ## Scope of this crate
//!
//! Owns the plan-v1 codec + emit-key derivation + the
//! static-linkage composer, implemented as a native
//! `wasm-encoder`-based backend (`compose_native_v2`).
//! `get-artifact` / `check-cache` are backed by
//! `wasmos-artifact-cache` — this crate does NOT own a second
//! content-addressed store.
//!
//! **Composer backend**: `compose_native_v2` is the only
//! composer path.  Earlier revisions of this crate shelled out
//! to `wac-graph`, and a transitional v1 (`ComponentBuilder`-
//! based) `compose_native` layer stood between v2 and the
//! wac-graph fallback.  Both have been retired: v2 handles
//! every production plan directly, so `compose()` is a thin
//! wrapper around it (with plan validation + linkage-mode gating
//! + trace instrumentation).
//!
//! ## Modules
//!
//! - `plan` — Rust structs mirroring `sys:compose/plan::plan-v1`
//!   plus canonical CBOR serialize/deserialize/validate/
//!   compute-digest.
//! - `emit_key` — deterministic `emit-key` derivation per
//!   ADR-0030.
//! - `error` — 1:1 Rust mirror of
//!   `sys:compose/types::error-code` + `error`.
//! - `compose` — public `compose(&plan, &blobs)` entry point.
//! - `native` — `compose_native_v2` and its helpers.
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
pub mod optimize;
pub mod plan;

// Slice-11 adapter synthesis — inserts a small subcomponent between
// a provider and a consumer whose WIT declares `use X.T` for a
// resource across two co-imported interfaces, so the composed
// wrapper's outer world unifies the resource identity and
// wasmparser's post-encode subtype check accepts the composition.
// See `docs/adapter-synthesis.md` (ported from wac-graph 2026-09-14).
pub mod adapter_blobs;
mod adapter_synth;
pub mod adapter_synth_runtime;
mod forwarding;

pub use compose::{compose, BlobProvider, CompositionResult};
pub use emit_key::derive_emit_key;
pub use error::{Error, ErrorCode};
pub use native::{compose_native_v2, PackageTypes};
pub use plan::{
    Capability, CapabilityLevel, ComponentId, ComponentSpec, DeterminismMode, Digest,
    ExplicitExport, ImportBinding, LinkageMode, PlanV1, Policy, ResourceLimits, SecretBinding,
};
