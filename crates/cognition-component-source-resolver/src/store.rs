//! [`SourceStore`] trait — how a caller-supplied backend
//! maps component ids to [`ComponentSource`].
//!
//! Implementations back onto local disk
//! ([`crate::LocalCacheStore`]), a remote artifact registry
//! (follow-on slice), in-memory bytes (for tests), or anything
//! else the resolver caller wires up.

use wasmos_runtime_api::ComponentSource;

/// The backend contract.  Given a component id, produce a
/// [`ComponentSource`] the wasmos runtime can compile, or
/// return an error describing why the lookup failed.
pub trait SourceStore {
    /// The concrete error type this store surfaces on lookup
    /// failure.  Stringly-typed so the resolver's aggregate
    /// error can carry the message without needing to know
    /// per-store error internals.
    fn fetch(&self, component_id: &str) -> Result<ComponentSource, String>;
}
