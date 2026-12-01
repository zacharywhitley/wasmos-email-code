//! # Durable local email store
//!
//! Scope for the directive's **E2** phase: SQLite metadata schema +
//! content-addressed blob layer backed by the native filesystem (ZeroFS
//! swap is a follow-on behind the same trait).
//!
//! ## Modules
//!
//! - [`schema`] — hand-rolled schema runner, FTS5 virtual table,
//!   V1 fresh-create + V1-to-V1 no-op migration.
//! - [`blobs`] — content-addressed blob store with staged-finalize,
//!   blake3 streaming digest, per-account path scoping, GC sweep.
//! - [`store`] — the `Store` handle tying metadata + blobs together.
//!
//! ADR-005 pins SQLite metadata + filesystem blob content; ADR-006
//! pins staged-finalize crash safety.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

pub mod blobs;
pub mod schema;
pub mod store;
pub mod tokenizer;

pub use tokenizer::IcuTokenizer;

pub use blobs::{BlobError, BlobStore, FsBlobStore, StagedBlob};
pub use schema::{SchemaError, SchemaRunner, SCHEMA_V1};
pub use store::{Store, StoreError};

/// Marker for the store crate's phase status.
pub const STORE_IMPLEMENTATION: StoreImplementation = StoreImplementation::Live;

/// Lifecycle marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreImplementation {
    /// Only the surface types compile; no SQLite, no blob writes.
    Scaffold,
    /// SQLite + filesystem live.
    Live,
}
