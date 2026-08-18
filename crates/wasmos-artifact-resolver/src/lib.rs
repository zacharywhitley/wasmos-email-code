//! `wasmos-artifact-resolver` — the D1-tail step of the WasmOS delivery
//! layer.
//!
//! Accepted in [ADR-0017]. Full design in
//! [docs/design/wasmos-delivery.md]. Composes:
//!
//! - `wasmos-manifest-codec` — parsed `DeploymentManifest` + the
//!   `walk_digests` order.
//! - `wasmos-artifact-cache` — the `ArtifactSource` trait and its
//!   filesystem / memory implementations.
//!
//! [ADR-0017]: ../../../docs/adr/ADR-0017-wasmos-delivery.md
//! [docs/design/wasmos-delivery.md]: ../../../docs/design/wasmos-delivery.md
//!
//! ## Contract
//!
//! [`resolve_manifest`] walks the manifest's digests via
//! `walk_digests` (control-plane → controller → target → components
//! → composition → workloads, deduplicated), fetches each through
//! the supplied `ArtifactSource`, and returns a
//! [`ResolvedArtifacts`] map keyed by wire-form digest.
//!
//! The `ArtifactSource` implementation is responsible for
//! verifying every returned byte string against its digest before
//! handing it to the resolver — the resolver trusts that contract
//! (per `fetch.wit:53`) and does not re-hash.
//!
//! ## Failure semantics
//!
//! Any digest that fails to resolve aborts the whole walk. The
//! error carries which digest failed and why. There is no partial
//! success surface — a manifest whose closure cannot be resolved
//! is not runnable, and the caller should not have to reconstruct
//! partial state.
//!
//! ## Scope
//!
//! D1-tail resolves bytes. Composition (running `wac plug` for the
//! `composition` steps) and admission (invoking the manifest's
//! `controller` on each workload) happen further along the pipeline
//! — after resolution and before instantiation — and land in later
//! phases. This crate stops at "every declared digest is on hand,
//! verified."
//!
//! ## Parallelism
//!
//! Sequential in this scaffold. The `ArtifactSource` trait is
//! `Send + Sync` when boxed (see `wasmos-artifact-cache::Composed`),
//! so a rayon-based parallel resolver drops in cleanly when the
//! extra dep is justified. Left as a follow-up because the
//! sequential path is correct today and adds no external
//! dependency.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod error;
mod resolve;

pub use error::ResolveError;
pub use resolve::{resolve_manifest, ResolvedArtifacts};
