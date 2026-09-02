//! Boot-time entry point for the ADR 0001 Layer 3 resolver.
//!
//! The full implementation now lives in the
//! [`wasmos-provider-manifest`](wasmos_provider_manifest) leaf crate
//! so consumers on the ADR-0029 abstraction path (which is
//! wasmtime-free) can walk a provider manifest out of a `.wasm`
//! custom section without depending on the whole umbrella + its
//! wasmtime pin. This module is a thin re-export layer preserving
//! the historical `wasmos_runtime::boot::*` API surface — existing
//! callers (native embedders, tests, `cognition/detect-component-
//! wasmos-linked`) don't need to change their imports.
//!
//! ## Public surface (unchanged from the extraction)
//!
//! - [`parse_manifest_from_wasm`] — extract the
//!   `wasmos-provider-manifest` custom section from an adapter's
//!   compiled wasm bytes and parse the JSON.
//! - [`resolve_from_wasms`] — one-shot boot pipeline: extract every
//!   adapter's manifest and hand the whole set to the pure
//!   [`resolve`] algorithm.
//! - [`BootError`] — failure modes for both.
//! - [`MANIFEST_SECTION`] — the custom-section name adapters embed
//!   into via `#[link_section = "…"]`.
//! - The resolver's public types
//!   ([`CapabilitySet`], [`ProviderManifest`], [`ResolveConfig`],
//!   [`Resolved`], [`SecurityLevel`], [`ResolveError`],
//!   [`Binding`], [`CapabilityEntry`], [`resolve`]) re-exported so
//!   callers need only depend on one namespace.

pub use wasmos_provider_manifest::{
    parse_manifest_from_wasm, resolve, resolve_from_wasms, Binding, BootError, CapabilityEntry,
    CapabilitySet, ProviderManifest, ResolveConfig, ResolveError, Resolved, SecurityLevel,
    MANIFEST_SECTION,
};
