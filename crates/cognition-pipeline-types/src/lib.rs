//! Type surface for the Cognition Component Pipeline Framework.
//!
//! Two layers, per spec `docs/spec/cognition-component-pipeline-framework.md`:
//!
//! - [`TypeTag`] (§9-§10) — the WIT-shaped structural identity of a
//!   pipeline edge, plus an optional semantic-metadata rider that
//!   captures the AI-specific attributes WIT can't express (NCHW vs
//!   NHWC, RGB vs BGR, value range, batch semantics).
//! - [`Compatibility`] (§11) — the enum returned by
//!   [`TypeTag::accepts`]: `Direct` when structural + semantic
//!   attributes match, `Adaptable` when a downstream adapter search
//!   supplies at least one bridging path, `Incompatible` with a
//!   structured list of reasons otherwise.
//!
//! This crate is the compatibility *engine's* type surface — it
//! defines the shapes but performs no adapter search itself.  The
//! bounded shortest-path search that produces
//! [`Compatibility::Adaptable`] lives in the sibling adapter-registry
//! surface (§13); this crate exposes the trait
//! [`AdapterLookup`] that the registry implements so callers can
//! run `accepts_with_adapters(other, registry)`.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod adapter;
pub mod compatibility;
pub mod determinism;
pub mod execution;
pub mod semantic;
pub mod stateful;
pub mod stream;
pub mod type_tag;

pub use adapter::{AdapterLookup, AdapterPath, AdapterStep};
pub use compatibility::{Compatibility, CompatibilityError};
pub use determinism::Determinism;
pub use execution::ExecutionHint;
pub use semantic::{ColorSpace, Layout, Range, SemanticMetadata};
pub use stateful::{NodeLifecycle, StatefulNodeSpec};
pub use stream::{EdgeMode, ExecutionMode, QueueConfig, QueuePolicy, Sample, SyncPolicy, Timestamp};
pub use type_tag::TypeTag;
